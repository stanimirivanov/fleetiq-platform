use super::{Route, State, invalid, key, text};
use crate::protected_request::{self, ProtectedRequestError, RequestAuthenticator};
use axum::{
    Json,
    extract::{State as ExtractState, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use fleetiq_postgres::DashboardError;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Command {
    Layout {
        asset_id: String,
        layer: Layer,
        revision: u32,
    },
    SaveLayout {
        asset_id: String,
        layer: Layer,
        revision: u32,
        generation: u32,
        digest: String,
        edits: Vec<Edit>,
    },
    Approve {
        publisher: String,
        digest: String,
    },
    Inspect {
        asset_id: String,
        file: String,
    },
    Install {
        asset_id: String,
        file: String,
    },
    Library {
        asset_id: String,
    },
    Preview {
        asset_id: String,
        digest: String,
    },
    Activate {
        asset_id: String,
        digest: String,
        generation: u32,
    },
    Rollback {
        asset_id: String,
        digest: String,
        generation: u32,
    },
    Retire {
        asset_id: String,
        generation: u32,
    },
    Resolve {
        asset_id: String,
        generation: u32,
    },
    Status {
        revision: u32,
    },
    Review {
        revision: u32,
        publisher: String,
        note: String,
    },
    Publish {
        revision: u32,
        digest: String,
    },
    Export {
        revision: u32,
    },
    ExportPinned {
        revision: u32,
        digest: String,
    },
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Layer {
    Customer,
    Personal,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Edit {
    panel: u8,
    field: String,
    value: String,
}

fn valid_edits(layer: &Layer, edits: &[Edit]) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    edits.len() <= 40
        && edits.iter().all(|edit| {
            (1..=20).contains(&edit.panel)
                && seen.insert((edit.panel, &edit.field))
                && match edit.field.as_str() {
                    "width" => matches!(edit.value.as_str(), "wide" | "standard"),
                    "label" => *layer == Layer::Customer && text(&edit.value),
                    _ => false,
                }
        })
}

fn fingerprint(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
fn brand(s: &str) -> bool {
    s.len() <= 63
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u8,
    dashboard_id: String,
    revision: u32,
    publisher: String,
    definition: super::Document,
}

fn portable(file: &str) -> bool {
    if file.len() > 60_000 {
        return false;
    }
    let Ok(m) = serde_json::from_str::<Manifest>(file) else {
        return false;
    };
    m.format == 1
        && m.revision > 0
        && text(&m.dashboard_id)
        && brand(&m.publisher)
        && m.definition.valid()
}
impl Command {
    fn valid(&self) -> bool {
        match self {
            Self::Approve { publisher, digest } => brand(publisher) && fingerprint(digest),
            Self::Inspect { asset_id, file } | Self::Install { asset_id, file } => {
                text(asset_id) && portable(file)
            }
            Self::SaveLayout {
                asset_id,
                layer,
                generation,
                digest,
                edits,
                revision,
            } => {
                text(asset_id)
                    && *generation > 0
                    && *revision < u32::MAX
                    && fingerprint(digest)
                    && valid_edits(layer, edits)
            }
            Self::Layout { asset_id, .. }
            | Self::Library { asset_id }
            | Self::Resolve { asset_id, .. }
            | Self::Retire { asset_id, .. } => text(asset_id),
            Self::Activate {
                asset_id, digest, ..
            }
            | Self::Rollback {
                asset_id, digest, ..
            }
            | Self::Preview { asset_id, digest } => text(asset_id) && fingerprint(digest),
            Self::Status { revision } | Self::Export { revision } => *revision > 0,
            Self::Review {
                revision,
                publisher,
                note,
            } => *revision > 0 && brand(publisher) && text(note),
            Self::Publish { revision, digest } | Self::ExportPinned { revision, digest } => {
                *revision > 0 && fingerprint(digest)
            }
        }
    }
}
pub(super) async fn handle<A: RequestAuthenticator>(
    ExtractState(s): ExtractState<Arc<State<A>>>,
    headers: HeaderMap,
    path: Route,
    body: Result<Json<Command>, JsonRejection>,
) -> Result<Response, ProtectedRequestError> {
    let auth = s
        .authorize::<fleetiq_access::ReadDashboards>(&headers, &path, true)
        .await?;
    let (Some(id), Ok(Json(cmd))) = (key(&path), body) else {
        return Ok(invalid());
    };
    if !cmd.valid() {
        return Ok(invalid());
    }
    // Check the pin against the same immutable bytes the authorized export read.
    // A separate status lookup would disclose state before distribution authority.
    let (cmd, pin) = match cmd {
        Command::ExportPinned { revision, digest } => (Command::Export { revision }, Some(digest)),
        other => (other, None),
    };
    let value = serde_json::to_value(cmd).map_err(|_| ProtectedRequestError::Internal)?;
    match fleetiq_postgres::dashboard_package(&s.pool, auth, &id, value).await {
        Ok(result)
            if pin.as_deref().is_none_or(|digest| {
                result.get("digest").and_then(serde_json::Value::as_str) == Some(digest)
            }) =>
        {
            Ok(protected_request::no_store(Json(result).into_response()))
        }
        Ok(_) | Err(DashboardError::Conflict) => Ok(protected_request::problem(
            StatusCode::CONFLICT,
            "urn:fleetiq:problem:dashboard-package-conflict",
            "Dashboard package unavailable or conflicting",
        )),
        Err(DashboardError::Denied) => Err(ProtectedRequestError::Forbidden),
        Err(DashboardError::Invalid) => Ok(invalid()),
        Err(DashboardError::Storage) => Err(ProtectedRequestError::Internal),
    }
}
