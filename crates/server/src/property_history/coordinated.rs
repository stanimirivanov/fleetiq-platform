//! One demand-driven frame. Polling has no per-property subscription or retained cursor.
use super::{
    Context, budget,
    dto::ChangeBody,
    handlers::{authorize, invalid, millis, target},
};
use crate::protected_request::{self, ProtectedRequestError, RequestAuthenticator};
use ProtectedRequestError::Internal;
use axum::{
    Json,
    extract::{
        Path, State,
        rejection::{JsonRejection, PathRejection},
    },
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use fleetiq_domain::{SignalBindingId, SignalTarget};
use fleetiq_history::{StoredPropertyChange, display::extrema};
use fleetiq_postgres::TelemetryResource;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Query {
    targets: Vec<Resource>,
    mode: Mode,
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Mode {
    Live {},
    Window {
        start_at_ms: String,
        end_at_ms: String,
        columns: u8,
    },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resource {
    asset_id: String,
    property_id: String,
    version: u32,
    binding: Option<Binding>,
}
#[derive(Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Binding {
    id: String,
    revision: String,
    start_ms: String,
    end_ms: Option<String>,
}
impl Binding {
    fn valid(&self) -> bool {
        let Some(start) = millis(&self.start_ms) else {
            return false;
        };
        SignalBindingId::new(self.id.as_str()).is_ok()
            && self
                .revision
                .parse::<u64>()
                .is_ok_and(|r| r > 0 && r.to_string() == self.revision)
            && self
                .end_ms
                .as_deref()
                .is_none_or(|s| millis(s).is_some_and(|end| end > start))
    }
    fn includes(&self, c: &StoredPropertyChange) -> bool {
        self.id == c.id().binding_id().as_str()
            && self.revision == c.id().binding_revision().get().to_string()
            && millis(&self.start_ms).is_some_and(|n| c.event_at().get() >= n)
            && self
                .end_ms
                .as_deref()
                .is_none_or(|s| millis(s).is_some_and(|end| c.event_at().get() < end))
    }
}
#[derive(Clone, Copy)]
struct Window {
    start: i64,
    end: i64,
    columns: u8,
}
struct Plan {
    targets: Vec<SignalTarget>,
    bindings: HashMap<SignalTarget, Option<Binding>>,
    window: Option<Window>,
}
impl Query {
    fn plan(self) -> Option<Plan> {
        if !(1..=100).contains(&self.targets.len()) {
            return None;
        }
        let window = match self.mode {
            Mode::Live {} => None,
            Mode::Window {
                start_at_ms,
                end_at_ms,
                columns,
            } => {
                let start = millis(&start_at_ms)?;
                let end = millis(&end_at_ms)?;
                if !(1..=604_800_000).contains(&end.checked_sub(start)?)
                    || !(1..=64).contains(&columns)
                {
                    return None;
                }
                Some(Window {
                    start,
                    end,
                    columns,
                })
            }
        };
        let mut targets = Vec::new();
        let mut bindings = HashMap::new();
        for r in self.targets {
            let key = target(r.asset_id, r.property_id, &r.version.to_string())?;
            if r.binding.as_ref().is_some_and(|b| !b.valid()) {
                return None;
            }
            if let Some(old) = bindings.get(&key) {
                if old != &r.binding {
                    return None;
                }
            } else {
                bindings.insert(key.clone(), r.binding);
                targets.push(key);
            }
        }
        Some(Plan {
            targets,
            bindings,
            window,
        })
    }
}
#[derive(Serialize)]
struct Frame<'a> {
    tenant_id: &'a str,
    evaluated_at_ms: String,
    generation: String,
    revision: String,
    pending: bool,
    series: Vec<Series<'a>>,
}

#[derive(Serialize)]
struct Series<'a> {
    asset_id: &'a str,
    property_id: &'a str,
    version: u32,
    coverage: &'static str,
    kind: Option<String>,
    unit: Option<String>,
    samples: usize,
    filtered: usize,
    changes: Vec<ChangeBody>,
    buckets: Vec<Bucket>,
}

#[derive(Serialize)]
struct Bucket {
    start_at_ms: String,
    end_at_ms: String,
    min: Option<String>,
    max: Option<String>,
    count: u32,
    excluded: u32,
}

fn encode_series<'a>(
    key: &'a SignalTarget,
    resource: Option<TelemetryResource>,
    binding: Option<&Binding>,
    window: Option<Window>,
) -> Result<Series<'a>, ProtectedRequestError> {
    let mut result = Series {
        asset_id: key.asset_id().as_str(),
        property_id: key.property().id().as_str(),
        version: key.property().version().get(),
        coverage: "unavailable",
        kind: None,
        unit: None,
        samples: 0,
        filtered: 0,
        changes: Vec::new(),
        buckets: Vec::new(),
    };
    let Some(mut resource) = resource else {
        return Ok(result);
    };
    if resource.archived {
        result.coverage = "archived";
        return Ok(result);
    }
    let total = resource.rows.len();
    if let Some(b) = binding {
        resource.rows.retain(|c| b.includes(c));
    }
    let rows = &resource.rows;
    result.samples = rows.len();
    result.filtered = total - rows.len();
    result.coverage = if resource.truncated {
        "partial"
    } else if window.is_some() {
        "hot"
    } else {
        "current"
    };
    result.changes = rows
        .iter()
        .take(8)
        .map(ChangeBody::new)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| Internal)?;
    if let Some(w) = window {
        result.buckets = extrema(
            w.start,
            w.end,
            w.columns,
            &resource.kind,
            resource.unit.as_deref(),
            rows,
        )
        .map_err(|_| Internal)?
        .into_iter()
        .map(|b| Bucket {
            start_at_ms: b.start.to_string(),
            end_at_ms: b.end.to_string(),
            min: b.min.map(|v| v.normalized().to_plain_string()),
            max: b.max.map(|v| v.normalized().to_plain_string()),
            count: b.count,
            excluded: b.excluded,
        })
        .collect();
    }
    result.kind = Some(resource.kind);
    result.unit = resource.unit;
    Ok(result)
}

pub(super) async fn read<A: RequestAuthenticator>(
    State(ctx): State<Arc<Context<A>>>,
    headers: HeaderMap,
    path: Result<Path<String>, PathRejection>,
    body: Result<Json<Query>, JsonRejection>,
) -> Result<Response, ProtectedRequestError> {
    let tenant = path.as_ref().map_or("", |p| p.0.as_str());
    let grant = authorize(&ctx, &headers, tenant).await?;
    ctx.guard.check(&headers)?;
    let Some(plan) = body.ok().and_then(|b| b.0.plan()) else {
        return Ok(invalid());
    };
    let Some(slot) = ctx.frames.enter(plan.window.is_none()).await else {
        return Ok(budget::denied());
    };
    if slot.waited {
        let fresh = authorize(&ctx, &headers, tenant).await?;
        if fresh.actor_id() != grant.actor_id() {
            return Err(ProtectedRequestError::Forbidden);
        }
    }
    let work = async {
        let mut snapshot = ctx
            .current
            .telemetry_group(&grant, &plan.targets, plan.window.map(|w| (w.start, w.end)))
            .await
            .map_err(|_| Internal)?;
        let evaluated = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Internal)?
            .as_millis();
        let mut series = Vec::new();
        let mut bytes = 0;
        for key in &plan.targets {
            let item = encode_series(
                key,
                snapshot.resources.remove(key),
                plan.bindings.get(key).and_then(Option::as_ref),
                plan.window,
            )?;
            bytes += serde_json::to_vec(&item).map_err(|_| Internal)?.len();
            if bytes > budget::RESPONSE_BYTES {
                return Ok(budget::denied());
            }
            series.push(item);
        }
        let frame = Frame {
            tenant_id: tenant,
            evaluated_at_ms: evaluated.to_string(),
            generation: snapshot.generation.to_string(),
            revision: snapshot.revision.to_string(),
            pending: snapshot.pending,
            series,
        };
        let payload = serde_json::to_vec(&frame).map_err(|_| Internal)?;
        if payload.len() > budget::RESPONSE_BYTES {
            return Ok(budget::denied());
        }
        Ok(protected_request::no_store(
            (
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                payload,
            )
                .into_response(),
        ))
    };
    let response = tokio::time::timeout(Duration::from_secs(8), async {
        if plan.window.is_some() {
            budget::run(&ctx.budgets, grant.tenant_id(), work).await
        } else {
            work.await
        }
    })
    .await
    .map_err(|_| Internal)??;
    let fresh = authorize(&ctx, &headers, tenant).await?;
    if fresh.actor_id() != grant.actor_id() {
        return Err(ProtectedRequestError::Forbidden);
    }
    Ok(response)
}
