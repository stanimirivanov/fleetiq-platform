//! Device-scoped evidence separate from the gateway and telemetry reads.
use super::{IngestionDiagnosticsService, MqttConnectionEvidence};
use crate::mqtt::canrover::Ring;
use fleetiq_access::{AuthorizedTenant, ManageProtocols};
use fleetiq_domain::{AssetId, TenantId};
use std::future::Future;

/// One read-only snapshot of `CANRover` progress for a registered device.
#[derive(Debug)]
pub struct CanroverDiagnostics {
    /// Database snapshot clock in Unix milliseconds.
    pub observed_at_ms: i64,
    /// Subscriber hop only, subject to independent expiry.
    pub adapter: Option<MqttConnectionEvidence>,
    /// Recent raw arrivals. A missing event cannot establish acceptance.
    pub records: Sample<Option<Acceptance>>,
    /// Independently sampled rejected arrivals.
    pub quarantines: Sample<Quarantine>,
    /// Advisory timings, independent of committed outcomes.
    pub receipts: Sample<Receipt>,
    /// Reconciliation decisions for the two rings.
    pub checks: Sample<SequenceCheck>,
    /// Last applied device report.
    pub status: Option<Status>,
    /// Oldest pending normaliser work.
    pub outbox_head: Option<OutboxHead>,
}

/// A bounded, redacted projection. No wire data or live authority.
pub trait CanroverDiagnosticsRepository: Send + Sync {
    /// Internal cause, never a response payload.
    type Error: std::error::Error + Send + Sync + 'static;
    /// Absence means the device is not registered in the selected tenant.
    fn canrover_snapshot<'a>(
        &'a self,
        tenant: &'a TenantId,
        device: &'a AssetId,
    ) -> impl Future<Output = Result<Option<CanroverDiagnostics>, Self::Error>> + Send + 'a;
}

impl<R: CanroverDiagnosticsRepository> IngestionDiagnosticsService<R> {
    /// Read `CANRover` evidence under current protocol management authority.
    /// # Errors
    /// Reports storage failures separately from missing devices.
    pub async fn canrover(
        &self,
        authorization: AuthorizedTenant<ManageProtocols>,
        device: &AssetId,
    ) -> Result<Option<CanroverDiagnostics>, R::Error> {
        self.repository
            .canrover_snapshot(authorization.tenant_id(), device)
            .await
    }
}

/// Independent maximum for each evidence stream.
pub const SAMPLE_LIMIT: usize = 8;

/// Most recent evidence, with coverage independent of the other streams.
#[derive(Debug)]
pub struct Sample<T> {
    /// At most eight entries in deterministic order.
    pub items: Vec<T>,
    /// At least one earlier entry was omitted.
    pub truncated: bool,
}

/// Original position within the selected pilot assignment.
#[derive(Clone, Copy, Debug)]
pub struct Record {
    /// The two rings advance independently.
    pub ring: Ring,
    /// Creating boot.
    pub boot: u32,
    /// Original queue position, unchanged by recovery.
    pub sequence: u32,
}

/// Application handoff status at the snapshot clock.
#[derive(Clone, Copy, Debug)]
pub enum Application {
    /// Never claimed.
    Queued,
    /// Lease deadline is in the future.
    Leased,
    /// Eligible for another attempt.
    Expired,
    /// Atomic consumer result committed.
    Completed,
}

/// First committed acceptance, independent of receipt delivery.
#[derive(Debug)]
pub struct Acceptance {
    /// Original queue position.
    pub record: Record,
    /// Host arrival of the first accepted copy.
    pub received_at_ms: i64,
    /// Whether a live copy won without receipt eligibility.
    pub live_copy: bool,
    /// A recovery envelope arrived first.
    pub recovery: bool,
    /// Only application records have a lease.
    pub application: Option<Application>,
    /// Final report only for a queue.dropped event.
    pub drop: Option<DropReport>,
}

/// Relation to durable custody. No decoder or private failure details.
#[derive(Clone, Copy, Debug)]
pub enum Disposition {
    /// Damage without verified identity. No terminal key.
    Unverified,
    /// First permanent quarantine of this position.
    First(Record),
    /// First permanent quarantine of opaque stored recovery.
    Stored(Record),
    /// Another copy of a quarantined winner.
    Repeat(Record),
    /// Different content under the same key.
    Conflict {
        /// Position shared with the winner.
        record: Record,
        /// Whether the original copy was accepted.
        accepted_winner: bool,
    },
}

/// One preserved arrival with its own immutable alert.
#[derive(Debug)]
pub struct Quarantine {
    /// Arrival of this copy.
    pub received_at_ms: i64,
    /// A live copy has no receipt rights.
    pub live_copy: bool,
    /// Delivery was on the recovery channel.
    pub recovery: bool,
    /// Relationship of this copy to the first disposition.
    pub disposition: Disposition,
}

/// A `QoS` 1 attempt with a successful broker acknowledgement of the receipt.
#[derive(Debug)]
pub struct Receipt {
    /// Original queue position.
    pub record: Record,
    /// Host input time for this attempt, including retries.
    pub received_at_ms: i64,
    /// Whether this attempt was a recovery.
    pub recovery: bool,
    /// False for quarantine, including a conflict with an accepted winner.
    pub accepted: bool,
    /// Monotonic elapsed time through receipt PUBACK.
    pub latency_ms: u32,
}

/// Final drop report on an accepted event. Ranges can overlap.
#[derive(Debug)]
pub struct DropReport {
    /// Affected queue.
    pub ring: Ring,
    /// Inclusive start.
    pub first: u32,
    /// Inclusive end.
    pub last: u32,
    /// Actual failed writes or skips, independent of span width.
    pub records: u32,
    /// Subset of actual drops previously reported stuck.
    pub stuck: u32,
}

/// Evidence from one eligible status for one ring.
#[derive(Debug)]
pub struct SequenceCheck {
    /// Host arrival of the status.
    pub received_at_ms: i64,
    /// Queue checked.
    pub ring: Ring,
    /// Reporting boot.
    pub boot: u32,
    /// Queue reset floor, zero if none applies.
    pub epoch_boot: u32,
    /// Oldest unconfirmed position reported.
    pub oldest: u32,
    /// Next position to allocate.
    pub next: u32,
    /// Exclusive reconciliation frontier.
    pub checked_until: u32,
    /// Inclusive range still reported open at this observation.
    pub open_drop: Option<[u32; 2]>,
    /// Confirmed losses in this decision, at most 64 inclusive ranges.
    pub lost: Vec<[u32; 2]>,
    /// Stable publication clock unique within this device and ring when loss was confirmed.
    pub loss_event_ms: Option<i64>,
}

/// Most recent applied status, independent of adapter activity.
#[derive(Debug)]
pub struct Status {
    /// Host arrival time.
    pub received_at_ms: i64,
    /// Exclusive age bound, absent on clock overflow.
    pub expires_at_ms: Option<i64>,
    /// Progress after the first snapshot on the connection.
    pub advanced: bool,
    /// Outstanding queue.stuck alert carried through expiry and Wills.
    pub queue_stuck_since_ms: Option<i64>,
}

/// Source of one pending publication cursor.
#[derive(Debug)]
pub enum Source {
    /// Original turn or corrected revision.
    Turn(Record, Option<i32>),
    /// Confirmed loss identified by ring and stable event clock within this device.
    Loss(Ring, i64),
}

/// Oldest unfinished cursor, independent of recent sample coverage.
#[derive(Debug)]
pub struct OutboxHead {
    /// Committed source of this delivery.
    pub source: Source,
    /// Original record or reporting status arrival.
    pub received_at_ms: i64,
    /// Time since enqueue, absent for legacy or future timestamps.
    pub age_ms: Option<i64>,
    /// Number of sequential successful broker acknowledgements.
    pub acknowledged: i32,
    /// Total number of messages on this cursor.
    pub total: i32,
}
