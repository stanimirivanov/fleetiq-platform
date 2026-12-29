//! Bounded operational evidence, independent of transport, SQL and health inference.
use fleetiq_access::{AuthorizedTenant, ManageProtocols};
use fleetiq_domain::{AssetId, TenantId};
use fleetiq_telemetry::AcceptedMessageId;
use std::{fmt, future::Future};

/// Maximum accepted-message rows returned for one device.
pub const DIAGNOSTIC_FRAME_LIMIT: usize = 64;
/// Maximum decoded positions inspected per sampled message.
pub const DIAGNOSTIC_OUTPUT_LIMIT: usize = 64;
/// Maximum distinct package/endpoint/signal tuples returned.
pub const DIAGNOSTIC_SOURCE_LIMIT: usize = 128;

/// Durable scheduling evidence; none of these states proves process liveness.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessingEvidence {
    /// Decoded marker exists, including empty output, without outstanding replay work.
    Decoded,
    /// Raw input exists without replay work or decoded completion evidence.
    Accepted,
    /// Pending work has never been claimed.
    Queued,
    /// An unexpired database lease exists; a claimant may nevertheless have died.
    Leased,
    /// Lease expired; recovery may retry or mark exhausted work poisoned.
    Expired,
    /// Scheduler recorded terminal rejection or exhaustion; intervention is required.
    Poisoned,
}
impl ProcessingEvidence {
    /// Classifies persisted facts using the database snapshot clock, never a device clock.
    #[must_use]
    pub fn classify(decoded: bool, status: Option<&str>, lease: Option<i64>, now: i64) -> Self {
        match status {
            Some("poisoned") => Self::Poisoned,
            Some("pending") => match lease {
                None => Self::Queued,
                Some(until) if until > now => Self::Leased,
                Some(_) => Self::Expired,
            },
            _ if decoded => Self::Decoded,
            _ => Self::Accepted,
        }
    }
}
/// Safe metadata for one accepted message. Opaque bytes and values are deliberately absent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiagnosticFrame {
    /// An immutable MQTT origin accompanies this accepted message.
    pub mqtt_origin: bool,
    /// Stable accepted-message identity within the authorized tenant.
    pub message_id: String,
    /// Exact decoder identity, not a current/floating selection.
    pub package_id: String,
    /// Immutable decoder version.
    pub package_version: String,
    /// Trusted receipt timestamp; historical/replayed data does not imply a live socket.
    pub received_at_ms: i64,
    /// Durable processing evidence evaluated at the snapshot clock.
    pub processing: ProcessingEvidence,
    /// Number of decoded outputs; None means no completion marker.
    pub observation_count: Option<i64>,
}
/// Observed decoder-owned source identity, not physical equipment inventory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObservedSource {
    /// Decoder package identity.
    pub package_id: String,
    /// Exact decoder version.
    pub package_version: String,
    /// Source endpoint reported by the decoder.
    pub endpoint_id: String,
    /// Source signal reported by the decoder.
    pub signal_id: String,
}
/// State observed by the commissioned adapter on its own broker connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MqttConnectionState {
    /// Attempt started, without a confirmed broker connection.
    Connecting,
    /// Broker acknowledged the connection, without a confirmed subscription.
    Connected,
    /// Exact subscription granted for this connection.
    Subscribed,
    /// The adapter ended this attempt, including clean shutdown.
    Disconnected,
}

/// Last subscriber observation. Neither the publisher nor a Will can supply it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MqttConnectionEvidence {
    generation: i64,
    state: MqttConnectionState,
    observed_at_ms: i64,
    expires_at_ms: i64,
}

impl MqttConnectionEvidence {
    /// Returns no evidence for a nonpositive generation or unrepresentable expiry.
    #[must_use]
    pub fn new(generation: i64, state: MqttConnectionState, observed_at_ms: i64) -> Option<Self> {
        if generation <= 0 {
            return None;
        }
        Some(Self {
            generation,
            state,
            observed_at_ms,
            expires_at_ms: observed_at_ms.checked_add(60_000)?,
        })
    }

    /// Increasing attempt number within one tenant and communication device.
    pub const fn generation(&self) -> i64 {
        self.generation
    }

    /// Historical state, even if the observation has since expired.
    pub const fn state(&self) -> MqttConnectionState {
        self.state
    }

    /// Database observation time in Unix milliseconds.
    pub const fn observed_at_ms(&self) -> i64 {
        self.observed_at_ms
    }

    /// Exclusive upper freshness bound in Unix milliseconds.
    pub const fn expires_at_ms(&self) -> i64 {
        self.expires_at_ms
    }

    /// Rejects future observations as well as expired evidence.
    #[must_use]
    pub const fn is_fresh(&self, now_ms: i64) -> bool {
        self.observed_at_ms <= now_ms && now_ms < self.expires_at_ms
    }
}

/// Consistent bounded snapshot; truncation flags describe coverage, not health.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IngestionDiagnostics {
    /// Latest adapter observation for this device, independent of receipt history.
    pub mqtt: Option<MqttConnectionEvidence>,
    /// Database transaction timestamp in Unix milliseconds.
    pub observed_at_ms: i64,
    /// Newest by receipt timestamp then message identity, at most 64 entries.
    pub frames: Vec<DiagnosticFrame>,
    /// More accepted messages exist outside this recent sample.
    pub frames_truncated: bool,
    /// First 64 output positions of each sampled completed frame were inspected.
    pub observations_truncated: bool,
    /// Lexicographically ordered distinct source tuples from that bounded prefix.
    pub sources: Vec<ObservedSource>,
    /// More distinct source tuples exist within the inspected output prefix.
    pub sources_truncated: bool,
}
/// Consumer-owned safe read port. Implementations must bound reads before aggregation.
pub trait IngestionDiagnosticsRepository: Send + Sync {
    /// Adapter failure; callers must redact underlying database diagnostics.
    type Error: std::error::Error + Send + Sync + 'static;
    /// Finds one retained message belonging to this device, independent of sample order.
    fn frame<'a>(
        &'a self,
        tenant: &'a TenantId,
        device: &'a AssetId,
        message: &'a AcceptedMessageId,
    ) -> impl Future<Output = Result<Option<DiagnosticFrame>, Self::Error>> + Send + 'a;

    /// Returns None for an absent communication device, Some(empty) for no activity.
    fn snapshot<'a>(
        &'a self,
        tenant: &'a TenantId,
        device: &'a AssetId,
    ) -> impl Future<Output = Result<Option<IngestionDiagnostics>, Self::Error>> + Send + 'a;
}
/// Authorized operator use case; authorization evidence supplies the tenant.
pub struct IngestionDiagnosticsService<R> {
    pub(crate) repository: R,
}

impl<R> fmt::Debug for IngestionDiagnosticsService<R> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("IngestionDiagnosticsService")
            .finish_non_exhaustive()
    }
}
impl<R: IngestionDiagnosticsRepository> IngestionDiagnosticsService<R> {
    /// Injects the capability's persistence port.
    pub const fn new(repository: R) -> Self {
        Self { repository }
    }
    /// Reads a single accepted frame, including one outside the recent window.
    /// # Errors
    /// Returns persistence failures. Missing and out-of-scope messages produce no frame.
    pub async fn frame(
        &self,
        authorization: AuthorizedTenant<ManageProtocols>,
        device: &AssetId,
        message: &AcceptedMessageId,
    ) -> Result<Option<DiagnosticFrame>, R::Error> {
        self.repository
            .frame(authorization.tenant_id(), device, message)
            .await
    }

    /// Reads safe evidence under current protocol-management authority.
    /// # Errors
    /// Returns persistence failures; absence is a separate outcome.
    pub async fn find(
        &self,
        authorization: AuthorizedTenant<ManageProtocols>,
        device: &AssetId,
    ) -> Result<Option<IngestionDiagnostics>, R::Error> {
        self.repository
            .snapshot(authorization.tenant_id(), device)
            .await
    }
}
#[cfg(test)]
mod tests {
    use super::ProcessingEvidence as E;

    #[test]
    fn mqtt_evidence_requires_a_positive_generation_and_representable_expiry() {
        use super::{MqttConnectionEvidence as Evidence, MqttConnectionState::Subscribed};
        assert_eq!(Evidence::new(0, Subscribed, 0), None);
        assert_eq!(Evidence::new(-1, Subscribed, 0), None);
        assert_eq!(Evidence::new(1, Subscribed, i64::MAX - 59_999), None);
        let last = Evidence::new(1, Subscribed, i64::MAX - 60_000).unwrap();
        assert_eq!(last.expires_at_ms(), i64::MAX);
        assert!(last.is_fresh(i64::MAX - 1));
        assert!(!last.is_fresh(i64::MAX));
    }

    #[test]
    fn silence_is_not_failure_and_expiry_is_not_poison_or_liveness() {
        assert_eq!(E::classify(false, None, None, 100), E::Accepted);
        // A legacy decode marker is independent of pending replay/checkpoint
        // work and must never hide a poisoned or still-queued session.
        assert_eq!(
            E::classify(true, Some("poisoned"), Some(0), 100),
            E::Poisoned
        );
        assert_eq!(E::classify(true, Some("pending"), None, 100), E::Queued);
        assert_eq!(E::classify(false, Some("pending"), None, 100), E::Queued);
        assert_eq!(
            E::classify(false, Some("pending"), Some(101), 100),
            E::Leased
        );
        assert_eq!(
            E::classify(false, Some("pending"), Some(100), 100),
            E::Expired
        );
        assert_eq!(
            E::classify(false, Some("poisoned"), Some(0), 100),
            E::Poisoned
        );
        assert_eq!(
            E::classify(true, Some("completed"), Some(0), 100),
            E::Decoded
        );
    }
}
