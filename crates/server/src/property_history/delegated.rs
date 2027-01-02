//! Isolated, opt-in specialist history. No routes are mounted on the native router.
mod tls;
use super::{admission::Frames, budget, cursor, dto, handlers};
use crate::protected_request::{ProtectedRequestError, no_store, problem};
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use fleetiq_access::{
    AuthorizedTenant, CallerAuthenticationService, ExternalIdentityAuthenticator, ReadTelemetry,
    TenantAuthorizationService,
    delegation::{Claims, LoginRegistry, Profile, Status},
};
use fleetiq_domain::{ExternalIdentity, TenantId, UnixTimeMillis};
use fleetiq_history::{PropertyHistoryQuery, PropertyHistoryService};
use fleetiq_postgres::{
    PostgresActorIdentityResolver, PostgresAssetPropertyChangeView, PostgresHistoryBudgets,
    PostgresLoginRegistry, PostgresTenantAccessPolicy,
};
use ring::hmac;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::{
    convert::Infallible,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;

/// Fresh server-side evidence. Never deserialize this from a request.
#[derive(Debug)]
pub struct Evidence {
    /// Signature-verified delegated issuance.
    pub claims: Claims,
    /// Independent authenticated status for this login.
    pub status: Status,
    /// Exact tenant with confirmed current enrollment.
    pub enrolled: TenantId,
}

/// Trusted issuer adapter. Verify signature, token type, issuer and current
/// enrollment and fetch independent status on every call. Return None on uncertainty.
pub trait Authority: Send + Sync + 'static {
    /// Never log or retain the presented credential.
    fn verify(
        &self,
        token: &str,
        tenant: &TenantId,
    ) -> impl Future<Output = Option<Evidence>> + Send;
}

/// Dedicated composition root. Requires explicit issuer wiring and a separate socket.
pub struct Reader<A> {
    pool: PgPool,
    authority: A,
    profile: Profile,
    key: hmac::Key,
    frames: Frames,
}
impl<A> std::fmt::Debug for Reader<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reader").finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    tenant_id: String,
    asset_id: String,
    property_id: String,
    version: u32,
    start_at_ms: String,
    end_at_ms: String,
    limit: u8,
    after: Option<String>,
}
#[derive(Serialize)]
struct Page {
    changes: Vec<dto::ChangeBody>,
    next_after: Option<String>,
    truncated: bool,
}

fn now() -> Option<i64> {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis(),
    )
    .ok()
}

// Only constructed after verification and durable resolution.
struct Registered(ExternalIdentity);
impl ExternalIdentityAuthenticator for Registered {
    type Credential = ();
    type Error = Infallible;
    fn authenticate(
        &self,
        (): &(),
    ) -> impl Future<Output = Result<Option<ExternalIdentity>, Self::Error>> + Send {
        std::future::ready(Ok(Some(self.0.clone())))
    }
}
type Grant = AuthorizedTenant<ReadTelemetry>;
impl<A: Authority> Reader<A> {
    /// Create an isolated instance. Restart invalidates all continuations.
    /// # Errors
    /// Returns an error if secure randomness is unavailable.
    pub fn new(pool: PgPool, profile: Profile, authority: A) -> Result<Self, getrandom::Error> {
        let mut key = [0; 32];
        getrandom::fill(&mut key)?;
        Ok(Self {
            pool,
            authority,
            profile,
            key: hmac::Key::new(hmac::HMAC_SHA256, &key),
            frames: Frames::new(),
        })
    }
    pub(super) fn router(self) -> Router {
        Router::new()
            .route("/private/v1/history", post(Self::read))
            .layer(DefaultBodyLimit::max(16_384))
            .with_state(Arc::new(self))
    }
    async fn authorize(&self, token: &str, tenant: &TenantId) -> Option<(Grant, Evidence)> {
        let evidence = self.authority.verify(token, tenant).await?;
        if &evidence.enrolled != tenant {
            return None;
        }
        let checked = self
            .profile
            .verify(&evidence.claims, Some(&evidence.status), now()?)?;
        let original = PostgresLoginRegistry::new(self.pool.clone())
            .resolve(&checked)
            .await
            .ok()??;
        let caller = CallerAuthenticationService::new(
            Registered(checked.claims().identity.clone()),
            PostgresActorIdentityResolver::new(self.pool.clone()),
        )
        .authenticate(&())
        .await
        .ok()?;
        if caller.actor_id() != &original {
            return None;
        }
        let grant =
            TenantAuthorizationService::new(PostgresTenantAccessPolicy::new(self.pool.clone()))
                .authorize::<ReadTelemetry>(caller, tenant.clone())
                .await
                .ok()?;
        self.profile
            .verify(&evidence.claims, Some(&evidence.status), now()?)?;
        Some((grant, evidence))
    }
    async fn read(
        State(reader): State<Arc<Self>>,
        headers: HeaderMap,
        input: Result<Json<Query>, axum::extract::rejection::JsonRejection>,
    ) -> Response {
        let Some(token) = credential(&headers) else {
            return ProtectedRequestError::Unauthorized.into_response();
        };
        let Ok(Json(input)) = input else {
            return handlers::invalid();
        };
        let Ok(tenant) = TenantId::new(input.tenant_id.clone()) else {
            return handlers::invalid();
        };
        match tokio::time::timeout(
            Duration::from_secs(5),
            reader.pending(token, &tenant, input),
        )
        .await
        {
            Ok(Ok(response)) => no_store(response),
            Ok(Err(error)) => error.into_response(),
            Err(_) => problem(
                StatusCode::GATEWAY_TIMEOUT,
                "urn:fleetiq:problem:history-timeout",
                "History unavailable",
            ),
        }
    }
    async fn pending(
        &self,
        token: &str,
        tenant: &TenantId,
        input: Query,
    ) -> Result<Response, ProtectedRequestError> {
        let Some(_slot) = self.frames.enter(false).await else {
            return Ok(budget::denied());
        };
        let (grant, initial) = self
            .authorize(token, tenant)
            .await
            .ok_or(ProtectedRequestError::Forbidden)?;
        let Some(query) = self.query(tenant, input) else {
            return Ok(handlers::invalid());
        };
        let actor = grant.actor_id().clone();
        let budgets = PostgresHistoryBudgets::new(self.pool.clone());
        let pending = budget::run(&budgets, tenant, self.page(grant, &query)).await?;
        let (final_grant, current) = self
            .authorize(token, tenant)
            .await
            .ok_or(ProtectedRequestError::Forbidden)?;
        if final_grant.actor_id() != &actor
            || current.claims.issuance != initial.claims.issuance
            || current.claims.session != initial.claims.session
        {
            return Err(ProtectedRequestError::Forbidden);
        }
        Ok(pending)
    }
    async fn page(
        &self,
        grant: Grant,
        query: &PropertyHistoryQuery,
    ) -> Result<Response, ProtectedRequestError> {
        let tenant = grant.tenant_id().clone();
        let service =
            PropertyHistoryService::new(PostgresAssetPropertyChangeView::new(self.pool.clone()));
        let page = match service.list(grant, query).await {
            Ok(page) => page,
            Err(e) => return handlers::history_error(&e),
        };
        let next_after = page
            .next_after()
            .map(|pos| {
                cursor::page_token(&tenant, query, pos).map(|key| self.seal(&key, query.limit()))
            })
            .transpose()
            .map_err(|_| ProtectedRequestError::Internal)?;
        let changes = page
            .changes()
            .iter()
            .map(dto::ChangeBody::new)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| ProtectedRequestError::Internal)?;
        let bytes = serde_json::to_vec(&Page {
            changes,
            truncated: next_after.is_some(),
            next_after,
        })
        .map_err(|_| ProtectedRequestError::Internal)?;
        if bytes.len() > budget::RESPONSE_BYTES {
            return Ok(budget::denied());
        }
        Ok((
            [(header::CONTENT_TYPE, "application/json")],
            Body::from(bytes),
        )
            .into_response())
    }
    fn seal(&self, key: &str, limit: u8) -> String {
        let mut context = hmac::Context::with_key(&self.key);
        context.update(&[limit]);
        context.update(key.as_bytes());
        format!("{}.{}", crate::hex::encode(context.sign().as_ref()), key)
    }
    fn query(&self, tenant: &TenantId, input: Query) -> Option<PropertyHistoryQuery> {
        let target = handlers::target(
            input.asset_id,
            input.property_id,
            &input.version.to_string(),
        )?;
        let start = handlers::millis(&input.start_at_ms)?;
        let end = handlers::millis(&input.end_at_ms)?;
        let after = if let Some(token) = input.after {
            let (_, key) = token.split_once('.')?;
            if !bool::from(
                token
                    .as_bytes()
                    .ct_eq(self.seal(key, input.limit).as_bytes()),
            ) {
                return None;
            }
            Some(cursor::page_key(key, tenant, &target, start, end)?)
        } else {
            None
        };
        PropertyHistoryQuery::new(
            target,
            UnixTimeMillis::new(start),
            UnixTimeMillis::new(end),
            input.limit,
            after,
        )
        .ok()
    }
}
fn credential(headers: &HeaderMap) -> Option<&str> {
    if headers.contains_key(header::COOKIE)
        || headers.contains_key(header::ORIGIN)
        || headers.get_all(header::AUTHORIZATION).iter().count() != 1
    {
        return None;
    }
    let token = headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")?;
    ((1..=8192).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_graphic()))
        .then_some(token)
}
