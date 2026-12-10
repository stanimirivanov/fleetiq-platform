//! Read-only candidate assessment. Anchors and current immutable rows are never deletion targets.
use super::EvidenceProtection;
/// Known consumer families; unresolved/exhausted work remains protected too.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetentionConsumer {
    /// Unfinished protocol replay.
    Replay,
    /// Unfinished semantic interpretation.
    Semantic,
    /// Calculator scheduling/preparation/work may still read hot history.
    Calculator,
    /// Pending, live or in-flight restore work.
    Restore,
    /// Unprocessed projection work still needs hot payloads.
    Projection,
}
impl RetentionConsumer {
    /// Stable non-sensitive diagnostic category.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Replay => "replay",
            Self::Semantic => "semantic",
            Self::Calculator => "calculator",
            Self::Restore => "restore",
            Self::Projection => "projection",
        }
    }
}
/// Additional payload blockers observed in a storage snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetentionStorageBlocker {
    /// The hot payload has already been reclaimed.
    ArchivedPayload,
    /// A current projection pins the identity or its archive manifest.
    CurrentProjection,
    /// A terminal calculator evaluation pins the identity or its archive manifest.
    PinnedAnalytics,
}
/// One bounded interpretation assessment, containing no telemetry values.
///
/// Callers cannot clear assessed protections to make a candidate eligible.
///
/// ```compile_fail
/// use fleetiq_history::lifecycle::retention::RetentionCandidate;
/// let mut candidate = RetentionCandidate::assess("sample".into(), None, 0, None, false, vec![]);
/// candidate.protections.clear();
/// ```
#[derive(Debug)]
pub struct RetentionCandidate {
    id: String,
    age_floor_ms: Option<i64>,
    archive_verified: bool,
    consumers: Vec<RetentionConsumer>,
    protections: Vec<EvidenceProtection>,
}
impl RetentionCandidate {
    /// Assesses policy, conservative age, archive receipt and every consumer hold.
    /// Source/device timestamps never establish age. Invalid/missing inputs fail closed.
    pub fn assess(
        id: String,
        age_floor_ms: Option<i64>,
        observed_at_ms: i64,
        hot_days: Option<i32>,
        archive_verified: bool,
        consumers: Vec<RetentionConsumer>,
    ) -> Self {
        let mut protections = Vec::new();
        let configured = hot_days.filter(|d| *d > 0);
        if configured.is_none() {
            protections.push(EvidenceProtection::PolicyDisabled);
        }
        let verified = archive_verified && age_floor_ms.is_some();
        if !verified {
            protections.push(EvidenceProtection::UnverifiedArchive);
        }
        if let (Some(days), Some(floor)) = (configured, age_floor_ms)
            && i128::from(observed_at_ms) - i128::from(floor) < i128::from(days) * 86_400_000
        {
            protections.push(EvidenceProtection::WithinHotRetention);
        }
        if !consumers.is_empty() {
            protections.push(EvidenceProtection::ActiveConsumer);
        }
        Self {
            id,
            age_floor_ms,
            archive_verified: verified,
            consumers,
            protections,
        }
    }
    /// Opaque digest of the complete interpretation identity. The digest carries no authorization.
    pub fn id(&self) -> &str {
        &self.id
    }
    /// Verified manifest lease end, a conservative floor after source visibility.
    pub const fn age_floor_ms(&self) -> Option<i64> {
        self.age_floor_ms
    }
    /// Whether a valid committed publication receipt established the archive evidence.
    /// The assessment performs no fresh provider durability check.
    pub const fn archive_verified(&self) -> bool {
        self.archive_verified
    }
    /// Conservative tenant-wide consumer holds considered in the assessment.
    pub fn consumers(&self) -> &[RetentionConsumer] {
        &self.consumers
    }
    /// Payload blockers in assessment order. Identity and lineage anchors are always retained.
    pub fn protections(&self) -> &[EvidenceProtection] {
        &self.protections
    }
    /// Appends a storage blocker once, preserving existing protections and their order.
    pub fn add_storage_blocker(&mut self, blocker: RetentionStorageBlocker) {
        let protection = match blocker {
            RetentionStorageBlocker::ArchivedPayload => EvidenceProtection::ArchivedPayload,
            RetentionStorageBlocker::CurrentProjection => EvidenceProtection::CurrentProjection,
            RetentionStorageBlocker::PinnedAnalytics => EvidenceProtection::PinnedAnalytics,
        };
        if !self.protections.contains(&protection) {
            self.protections.push(protection);
        }
    }
    /// Eligible only as a future payload candidate; never authority to mutate an immutable row.
    pub fn payload_eligible(&self) -> bool {
        self.protections.is_empty()
    }
    /// Potential logical bytes of three BIGINT projection fields, not disk reclamation.
    pub fn estimated_reclaimable_bytes(&self) -> u64 {
        if self.payload_eligible() { 24 } else { 0 }
    }
}
/// Consistent bounded sample; not a whole-tenant inventory or executor permit.
#[derive(Debug)]
pub struct RetentionPreview {
    /// Database snapshot time, in signed Unix milliseconds.
    pub observed_at_ms: i64,
    /// Exact latest policy revision; zero means absent. Disabled revisions remain explicit.
    pub policy_revision: i64,
    /// At most one hundred interpretations in stable complete-identity order.
    pub candidates: Vec<RetentionCandidate>,
    /// A look-ahead found more interpretations than the sample limit.
    pub has_more: bool,
}
