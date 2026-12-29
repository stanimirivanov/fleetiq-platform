//! Single-assignment journal. Receipt bytes leave this module only after successful COMMIT.
use fleetiq_canrover::{
    AlarmSnapshot, BootProfile, QueueReport, QueueRing, Snapshot,
    bench::{Publication, Record},
};
use fleetiq_mqtt::{Failure, canrover::Delivery};
use serde_json::json;
use sqlx::{Connection, PgConnection};

pub(super) fn database_failure(error: sqlx::Error) -> Failure {
    match error {
        // PostgreSQL rolled back a serialization failure, deadlock or lock refusal.
        sqlx::Error::Database(db)
            if matches!(db.code().as_deref(), Some("40001" | "40P01" | "55P03")) =>
        {
            Failure::Unavailable
        }
        // A broken database session may have lost the single-owner lock.
        sqlx::Error::Io(_) | sqlx::Error::Protocol(_) => Failure::Session,
        _ => Failure::Configuration,
    }
}

async fn snapshot(
    db: &mut PgConnection,
    input: &Delivery<'_>,
    received_us: i64,
    kind: &str,
    state: &Snapshot,
    ranges: Option<AlarmSnapshot<'_>>,
) -> Result<(), Failure> {
    let stuck = matches!(state, Snapshot::Status(status) if status.stuck());
    let windows = ranges.map(|r| {
        json!({
            "t": [r.telemetry().oldest, r.telemetry().next],
            "e": [r.events().oldest, r.events().next],
            "drops": r.telemetry().drops.is_some() || r.events().drops.is_some()
        })
        .to_string()
    });
    sqlx::query(indoc::indoc! { r"
        INSERT INTO bench.snapshots (
            kind,
            payload,
            stuck,
            windows,
            received_us)
        VALUES (
            $1,
            $2,
            $3,
            $4 ::jsonb,
            $5)
        " })
    .bind(kind)
    .bind(input.payload)
    .bind(stuck)
    .bind(windows)
    .bind(received_us)
    .execute(db)
    .await
    .map_err(database_failure)?;
    Ok(())
}

#[derive(Clone, Copy)]
enum Disposition {
    Accepted,
    Stored,
    Repeat,
    Conflict,
    Unsupported,
}

impl Disposition {
    fn name(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Stored => "stored",
            Self::Repeat => "repeat",
            Self::Conflict => "conflict",
            Self::Unsupported => "unsupported",
        }
    }

    fn receipt(self, record: &Record<'_>) -> Option<Vec<u8>> {
        match self {
            Self::Accepted | Self::Stored | Self::Repeat => Some(record.winner_receipt()),
            Self::Conflict => Some(record.original().quarantined_receipt()),
            Self::Unsupported => None,
        }
    }
}

async fn disposition(
    db: &mut PgConnection,
    record: &Record<'_>,
    qos: u8,
    recovery: bool,
    received_us: i64,
) -> Result<Disposition, Failure> {
    let original = record.original();
    let id = original.identity();
    let ring = id.ring();
    let boot = i64::from(id.boot().get());
    let sq = i64::from(id.sequence());
    let stable = original.stable().as_bytes();
    if recovery {
        let allowed: bool = sqlx::query_scalar(indoc::indoc! { r"
            SELECT count(DISTINCT (ring, boot, sq)) < 10
                OR coalesce(bool_or((ring, boot, sq) = ($1, $2, $3)), FALSE)
            FROM bench.deliveries
            WHERE suffix = 'recover'
                AND ring IS NOT NULL
                AND received_us > $4
            " })
        .bind(ring)
        .bind(boot)
        .bind(sq)
        .bind(received_us - 86_400_000_000)
        .fetch_one(&mut *db)
        .await
        .map_err(database_failure)?;
        if !allowed {
            return Err(Failure::Rejected);
        }
    }
    let stored = record.quarantine_only();
    let claim = sqlx::query(indoc::indoc! { r"
        INSERT INTO bench.winners (
            ring,
            boot,
            sq,
            stable,
            stored)
        VALUES (
            $1,
            $2,
            $3,
            $4,
            $5)
        ON CONFLICT
            DO NOTHING
        " })
    .bind(ring)
    .bind(boot)
    .bind(sq)
    .bind(stable)
    .bind(stored)
    .execute(&mut *db)
    .await
    .map_err(database_failure)?;
    if claim.rows_affected() == 0 {
        // Use a fresh snapshot after a competing insert. Equal bytes alone
        // cannot turn an opaque stored recovery into an ordinary publication.
        let same: bool = sqlx::query_scalar(indoc::indoc! { r"
            SELECT STABLE = $4
                AND STORED = $5
            FROM bench.winners
            WHERE ring = $1
                AND boot = $2
                AND sq = $3
            " })
        .bind(ring)
        .bind(boot)
        .bind(sq)
        .bind(stable)
        .bind(stored)
        .fetch_one(db)
        .await
        .map_err(database_failure)?;
        return Ok(if same {
            Disposition::Repeat
        } else {
            Disposition::Conflict
        });
    }
    if stored {
        return Ok(Disposition::Stored);
    }
    accept(db, record, qos).await?;
    Ok(Disposition::Accepted)
}

async fn accept(db: &mut PgConnection, record: &Record<'_>, qos: u8) -> Result<(), Failure> {
    let original = record.original();
    let id = original.identity();
    let reset_ring = match original.queue_report() {
        Some(QueueReport::Reset(QueueRing::Telemetry)) => Some("t"),
        Some(QueueReport::Reset(QueueRing::Event)) => Some("e"),
        Some(QueueReport::Dropped { .. }) | None => None,
    };
    let frames: Vec<_> = record
        .frames()
        .iter()
        .map(|sample| {
            json!({
                "slot": if sample.bus == 0 { "a1" } else { "a2" },
                "bus": sample.bus, "id": sample.id, "offset_ms": sample.offset_ms,
                "count": sample.count, "bytes": sample.data,
            })
        })
        .collect();
    sqlx::query(indoc::indoc! { r"
        INSERT INTO bench.records (
            ring,
            boot,
            sq,
            frames,
            history,
            qos,
            reset_ring)
        VALUES (
            $1,
            $2,
            $3,
            $4 ::jsonb,
            $5,
            $6,
            $7)
        " })
    .bind(id.ring())
    .bind(i64::from(id.boot().get()))
    .bind(i64::from(id.sequence()))
    .bind(json!(frames).to_string())
    .bind(original.history())
    .bind(i16::from(qos))
    .bind(reset_ring)
    .execute(&mut *db)
    .await
    .map_err(database_failure)?;
    Ok(())
}

pub(super) async fn commit(
    db: &mut PgConnection,
    profile: &BootProfile<'_>,
    input: &Delivery<'_>,
    digest: &str,
) -> Result<Option<(i64, Vec<u8>)>, Failure> {
    let prefix = format!("fms/v1/{}/dev/{}/", profile.org, profile.did);
    let kind = input.topic.strip_prefix(&prefix).ok_or(Failure::Rejected)?;
    let received = input
        .received
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| Failure::Configuration)?;
    let received_us = i64::try_from(received.as_micros()).map_err(|_| Failure::Configuration)?;
    let mut tx = db.begin().await.map_err(database_failure)?;
    let (record, outcome) = match profile.bench_publication(input.topic, input.payload) {
        Ok(Publication::State(state, ranges)) => {
            snapshot(&mut tx, input, received_us, kind, &state, ranges).await?;
            super::check_profile(digest).await?;
            tx.commit().await.map_err(database_failure)?;
            return Ok(None);
        }
        Ok(Publication::Queued(record)) => {
            let ready: bool = sqlx::query_scalar(indoc::indoc! { r"
                SELECT EXISTS (
                        SELECT 1
                        FROM bench.snapshots
                        WHERE kind = 'meta')
                " })
            .fetch_one(&mut *tx)
            .await
            .map_err(database_failure)?;
            if !ready {
                return Err(Failure::Rejected);
            }
            let outcome =
                disposition(&mut tx, &record, input.qos, kind == "recover", received_us).await?;
            (Some(record), outcome)
        }
        Err(_) if input.retained => return Err(Failure::Rejected),
        Err(_) => (None, Disposition::Unsupported),
    };
    let key = record.as_ref().map(|r| r.original().identity());
    let ordinal: i64 = sqlx::query_scalar(indoc::indoc! { r"
        INSERT INTO bench.deliveries (
            ring,
            boot,
            sq,
            suffix,
            qos,
            payload,
            disposition,
            received_us)
        VALUES (
            $1,
            $2,
            $3,
            $4,
            $5,
            $6,
            $7,
            $8)
        RETURNING ordinal
        " })
    .bind(key.map(|id| id.ring()))
    .bind(key.map(|id| i64::from(id.boot().get())))
    .bind(key.map(|id| i64::from(id.sequence())))
    .bind(kind)
    .bind(i16::from(input.qos))
    .bind(input.payload)
    .bind(outcome.name())
    .bind(received_us)
    .fetch_one(&mut *tx)
    .await
    .map_err(database_failure)?;
    super::check_profile(digest).await?;
    tx.commit().await.map_err(database_failure)?;
    Ok(record
        .filter(|_| input.qos == 1)
        .and_then(|r| outcome.receipt(&r))
        .map(|bytes| (ordinal, bytes)))
}
