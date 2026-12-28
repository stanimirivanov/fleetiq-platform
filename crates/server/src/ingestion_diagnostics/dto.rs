//! Closed response vocabulary. Safe DTOs cannot carry raw payload/state/value bytes.
use fleetiq_ingestion::{IngestionDiagnostics, ProcessingEvidence};
use serde::Serialize;
#[derive(Serialize)]
pub(super) struct SnapshotBody {
    observed_at_ms: i64,
    connection_liveness: &'static str,
    worker_liveness: &'static str,
    coverage: Coverage,
    frames: Vec<Frame>,
    sources: Vec<Source>,
}
#[derive(Serialize)]
struct Coverage {
    frame_limit: usize,
    output_limit_per_frame: usize,
    source_limit: usize,
    frames_truncated: bool,
    observations_truncated: bool,
    sources_truncated: bool,
}
#[derive(Serialize)]
struct Frame {
    message_id: String,
    package_id: String,
    package_version: String,
    received_at_ms: i64,
    processing: &'static str,
    observation_count: Option<i64>,
}
#[derive(Serialize)]
struct Source {
    package_id: String,
    package_version: String,
    endpoint_id: String,
    signal_id: String,
}
impl From<IngestionDiagnostics> for SnapshotBody {
    fn from(s: IngestionDiagnostics) -> Self {
        Self {
            observed_at_ms: s.observed_at_ms,
            connection_liveness: "not_observed",
            worker_liveness: "not_observed",
            coverage: Coverage {
                frame_limit: fleetiq_ingestion::DIAGNOSTIC_FRAME_LIMIT,
                output_limit_per_frame: fleetiq_ingestion::DIAGNOSTIC_OUTPUT_LIMIT,
                source_limit: fleetiq_ingestion::DIAGNOSTIC_SOURCE_LIMIT,
                frames_truncated: s.frames_truncated,
                observations_truncated: s.observations_truncated,
                sources_truncated: s.sources_truncated,
            },
            frames: s
                .frames
                .into_iter()
                .map(|r| Frame {
                    message_id: r.message_id,
                    package_id: r.package_id,
                    package_version: r.package_version,
                    received_at_ms: r.received_at_ms,
                    observation_count: r.observation_count,
                    processing: match r.processing {
                        ProcessingEvidence::Decoded => "decoded",
                        ProcessingEvidence::Accepted => "accepted",
                        ProcessingEvidence::Queued => "queued",
                        ProcessingEvidence::Leased => "leased",
                        ProcessingEvidence::Expired => "expired",
                        ProcessingEvidence::Poisoned => "poisoned",
                    },
                })
                .collect(),
            sources: s
                .sources
                .into_iter()
                .map(|r| Source {
                    package_id: r.package_id,
                    package_version: r.package_version,
                    endpoint_id: r.endpoint_id,
                    signal_id: r.signal_id,
                })
                .collect(),
        }
    }
}

/// Preserve the closed diagnostics schema for existing operator clients.
#[derive(Serialize)]
pub(super) struct MqttSnapshotBody {
    ingestion: SnapshotBody,
    mqtt_message_ids: Vec<String>,
    adapter: Option<AdapterObservation>,
}

#[derive(Serialize)]
struct AdapterObservation {
    observer: &'static str,
    scope: &'static str,
    generation: String,
    state: &'static str,
    observed_at_ms: i64,
    expires_at_ms: i64,
    fresh: bool,
}

fn adapter_observation(
    evidence: fleetiq_ingestion::MqttConnectionEvidence,
    now: i64,
) -> AdapterObservation {
    use fleetiq_ingestion::MqttConnectionState;
    AdapterObservation {
        observer: "adapter",
        scope: "subscriber_to_broker",
        generation: evidence.generation().to_string(),
        state: match evidence.state() {
            MqttConnectionState::Connecting => "connecting",
            MqttConnectionState::Connected => "connected",
            MqttConnectionState::Subscribed => "subscribed",
            MqttConnectionState::Disconnected => "disconnected",
        },
        observed_at_ms: evidence.observed_at_ms(),
        expires_at_ms: evidence.expires_at_ms(),
        fresh: evidence.is_fresh(now),
    }
}

impl From<IngestionDiagnostics> for MqttSnapshotBody {
    fn from(snapshot: IngestionDiagnostics) -> Self {
        let adapter = snapshot
            .mqtt
            .map(|evidence| adapter_observation(evidence, snapshot.observed_at_ms));
        let mqtt_message_ids = snapshot
            .frames
            .iter()
            .filter(|frame| frame.mqtt_origin)
            .map(|frame| frame.message_id.clone())
            .collect();
        Self {
            ingestion: snapshot.into(),
            mqtt_message_ids,
            adapter,
        }
    }
}

mod canrover;
pub(super) use canrover::CanroverBody;
