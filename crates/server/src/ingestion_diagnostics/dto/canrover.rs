use super::{AdapterObservation, Serialize, adapter_observation};
use fleetiq_ingestion::canrover_diagnostics as evidence;

#[derive(Serialize)]
pub(in crate::ingestion_diagnostics) struct CanroverBody {
    observed_at_ms: i64,
    adapter: Option<AdapterObservation>,
    records: Records,
    quarantines: Sample<Quarantine>,
    receipts: Sample<Receipt>,
    checks: Sample<SequenceCheck>,
    status: Option<Status>,
    outbox_head: Option<OutboxHead>,
    telemetry_freshness: &'static str,
}

impl From<evidence::CanroverDiagnostics> for CanroverBody {
    fn from(snapshot: evidence::CanroverDiagnostics) -> Self {
        Self {
            observed_at_ms: snapshot.observed_at_ms,
            adapter: snapshot
                .adapter
                .map(|evidence| adapter_observation(evidence, snapshot.observed_at_ms)),
            records: snapshot.records.into(),
            quarantines: snapshot.quarantines.into(),
            receipts: snapshot.receipts.into(),
            checks: snapshot.checks.into(),
            status: snapshot.status.map(|status| Status {
                received_at_ms: status.received_at_ms,
                advanced: status.advanced,
                expires_at_ms: status.expires_at_ms,
                within_heartbeat_window: status.received_at_ms <= snapshot.observed_at_ms
                    && status
                        .expires_at_ms
                        .is_some_and(|expiry| snapshot.observed_at_ms < expiry),
                queue_stuck_since_ms: status.queue_stuck_since_ms,
            }),
            outbox_head: snapshot.outbox_head.map(OutboxHead::from),
            telemetry_freshness: "not_observed",
        }
    }
}

#[derive(Serialize)]
struct Records {
    items: Vec<Acceptance>,
    missing_events: usize,
    truncated: bool,
}

impl From<evidence::Sample<Option<evidence::Acceptance>>> for Records {
    fn from(sample: evidence::Sample<Option<evidence::Acceptance>>) -> Self {
        let count = sample.items.len();
        let items: Vec<_> = sample
            .items
            .into_iter()
            .flatten()
            .map(Acceptance::from)
            .collect();
        Self {
            missing_events: count - items.len(),
            items,
            truncated: sample.truncated,
        }
    }
}

#[derive(Serialize)]
struct Sample<T> {
    items: Vec<T>,
    truncated: bool,
}

impl<S, T: From<S>> From<evidence::Sample<S>> for Sample<T> {
    fn from(sample: evidence::Sample<S>) -> Self {
        Self {
            items: sample.items.into_iter().map(T::from).collect(),
            truncated: sample.truncated,
        }
    }
}

#[derive(Serialize)]
struct Record {
    ring: &'static str,
    boot: u32,
    sequence: u32,
}

impl From<evidence::Record> for Record {
    fn from(record: evidence::Record) -> Self {
        Self {
            ring: record.ring.tag(),
            boot: record.boot,
            sequence: record.sequence,
        }
    }
}

#[derive(Serialize)]
struct Acceptance {
    record: Record,
    received_at_ms: i64,
    qos: u8,
    recovery: bool,
    outcome: &'static str,
    drop: Option<DropReport>,
    application: Option<&'static str>,
}

impl From<evidence::Acceptance> for Acceptance {
    fn from(row: evidence::Acceptance) -> Self {
        use evidence::Application;
        Self {
            record: row.record.into(),
            received_at_ms: row.received_at_ms,
            qos: u8::from(!row.live_copy),
            recovery: row.recovery,
            outcome: "accepted",
            drop: row.drop.map(|report| DropReport {
                ring: report.ring.tag(),
                first: report.first,
                last: report.last,
                records: report.records,
                stuck: report.stuck,
            }),
            application: row.application.map(|stage| match stage {
                Application::Queued => "queued",
                Application::Leased => "leased",
                Application::Expired => "expired",
                Application::Completed => "completed",
            }),
        }
    }
}

#[derive(Serialize)]
struct Quarantine {
    record: Option<Record>,
    received_at_ms: i64,
    qos: u8,
    recovery: bool,
    disposition: &'static str,
    outcome: Option<&'static str>,
    winner: Option<&'static str>,
}

impl From<evidence::Quarantine> for Quarantine {
    fn from(row: evidence::Quarantine) -> Self {
        use evidence::Disposition;
        let (disposition, record, winner) = match row.disposition {
            Disposition::Unverified => ("unverified", None, None),
            Disposition::First(record) => ("first", Some(record), Some("quarantined")),
            Disposition::Stored(record) => ("stored", Some(record), Some("quarantined")),
            Disposition::Repeat(record) => ("repeat", Some(record), Some("quarantined")),
            Disposition::Conflict {
                record,
                accepted_winner,
            } => (
                "conflict",
                Some(record),
                Some(if accepted_winner {
                    "accepted"
                } else {
                    "quarantined"
                }),
            ),
        };
        Self {
            record: record.map(Record::from),
            received_at_ms: row.received_at_ms,
            qos: u8::from(!row.live_copy),
            recovery: row.recovery,
            disposition,
            outcome: record.map(|_| "quarantined"),
            winner,
        }
    }
}

#[derive(Serialize)]
struct Receipt {
    record: Record,
    received_at_ms: i64,
    outcome: &'static str,
    recovery: bool,
    latency_ms: u32,
}

impl From<evidence::Receipt> for Receipt {
    fn from(row: evidence::Receipt) -> Self {
        Self {
            record: row.record.into(),
            received_at_ms: row.received_at_ms,
            outcome: if row.accepted {
                "accepted"
            } else {
                "quarantined"
            },
            recovery: row.recovery,
            latency_ms: row.latency_ms,
        }
    }
}

#[derive(Serialize)]
struct DropReport {
    ring: &'static str,
    first: u32,
    last: u32,
    records: u32,
    stuck: u32,
}

#[derive(Serialize)]
struct Status {
    received_at_ms: i64,
    advanced: bool,
    queue_stuck_since_ms: Option<i64>,
    expires_at_ms: Option<i64>,
    within_heartbeat_window: bool,
}

#[derive(Serialize)]
struct SequenceCheck {
    received_at_ms: i64,
    ring: &'static str,
    boot: u32,
    epoch_boot: u32,
    oldest: u32,
    next: u32,
    checked_until: u32,
    open_drop: Option<[u32; 2]>,
    lost: Vec<[u32; 2]>,
    loss_event_ms: Option<i64>,
}

impl From<evidence::SequenceCheck> for SequenceCheck {
    fn from(row: evidence::SequenceCheck) -> Self {
        Self {
            received_at_ms: row.received_at_ms,
            ring: row.ring.tag(),
            boot: row.boot,
            epoch_boot: row.epoch_boot,
            oldest: row.oldest,
            next: row.next,
            checked_until: row.checked_until,
            open_drop: row.open_drop,
            lost: row.lost,
            loss_event_ms: row.loss_event_ms,
        }
    }
}

#[derive(Serialize)]
struct OutboxHead {
    record: Option<Record>,
    revision: Option<i32>,
    loss_ring: Option<&'static str>,
    loss_event_ms: Option<i64>,
    received_at_ms: i64,
    age_ms: Option<i64>,
    acknowledged: i32,
    total: i32,
}

impl From<evidence::OutboxHead> for OutboxHead {
    fn from(row: evidence::OutboxHead) -> Self {
        let (record, revision, loss_ring, loss_event_ms) = match row.source {
            evidence::Source::Turn(record, rev) => (Some(record.into()), rev, None, None),
            evidence::Source::Loss(ring, clock) => (None, None, Some(ring.tag()), Some(clock)),
        };
        Self {
            record,
            revision,
            loss_ring,
            loss_event_ms,
            received_at_ms: row.received_at_ms,
            age_ms: row.age_ms,
            acknowledged: row.acknowledged,
            total: row.total,
        }
    }
}
