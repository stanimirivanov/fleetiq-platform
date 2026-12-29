//! Single-assignment journal. Receipt bytes leave this module only after successful COMMIT.
use fleetiq_canrover::{
    BootProfile, Snapshot,
    bench::{Publication, Record},
};
use fleetiq_mqtt::{Failure, canrover::Delivery};
use serde_json::json;
use sqlx::{Connection, PgConnection};

fn unavailable(_: sqlx::Error) -> Failure {
    Failure::Unavailable
}

async fn snapshot(
    db: &mut PgConnection,
    profile: &BootProfile<'_>,
    input: &Delivery<'_>,
    kind: &str,
    state: &Snapshot,
) -> Result<(), Failure> {
    let stuck = matches!(state, Snapshot::Status(status) if status.stuck());
    let (_, ranges) = profile
        .snapshot_with_alarms(input.topic, input.payload)
        .map_err(|_| Failure::Rejected)?;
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
            windows)
        VALUES (
            $1,
            $2,
            $3,
            $4 ::jsonb)
        " })
    .bind(kind)
    .bind(input.payload)
    .bind(stuck)
    .bind(windows)
    .execute(db)
    .await
    .map_err(unavailable)?;
    Ok(())
}

async fn disposition(
    db: &mut PgConnection,
    record: &Record<'_>,
    qos: u8,
    recovery: bool,
) -> Result<&'static str, Failure> {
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
                AND observed > clock_timestamp() - interval '24 hours'
            " })
        .bind(ring)
        .bind(boot)
        .bind(sq)
        .fetch_one(&mut *db)
        .await
        .map_err(unavailable)?;
        if !allowed {
            return Err(Failure::Rejected);
        }
    }
    if record.quarantine_only() {
        return Ok("stored");
    }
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
    let result = sqlx::query(indoc::indoc! { r"
        INSERT INTO bench.records (
            ring,
            boot,
            sq,
            stable,
            frames,
            history,
            qos)
        VALUES (
            $1,
            $2,
            $3,
            $4,
            $5 ::jsonb,
            $6,
            $7)
        ON CONFLICT (
            ring,
            boot,
            sq)
            DO NOTHING
        " })
    .bind(ring)
    .bind(boot)
    .bind(sq)
    .bind(stable)
    .bind(json!(frames).to_string())
    .bind(original.history())
    .bind(i16::from(qos))
    .execute(&mut *db)
    .await
    .map_err(unavailable)?;
    if result.rows_affected() == 1 {
        return Ok("accepted");
    }
    let same: bool = sqlx::query_scalar(indoc::indoc! { r"
        SELECT STABLE = $4
        FROM bench.records
        WHERE ring = $1
            AND boot = $2
            AND sq = $3
        " })
    .bind(ring)
    .bind(boot)
    .bind(sq)
    .bind(stable)
    .fetch_one(db)
    .await
    .map_err(unavailable)?;
    Ok(if same { "repeat" } else { "conflict" })
}

pub(super) async fn commit(
    db: &mut PgConnection,
    profile: &BootProfile<'_>,
    input: &Delivery<'_>,
) -> Result<Option<(i64, Vec<u8>)>, Failure> {
    let prefix = format!("fms/v1/{}/dev/{}/", profile.org, profile.did);
    let kind = input.topic.strip_prefix(&prefix).ok_or(Failure::Rejected)?;
    let mut tx = db.begin().await.map_err(unavailable)?;
    let (record, outcome) = match profile.bench_publication(input.topic, input.payload) {
        Ok(Publication::State(state)) => {
            snapshot(&mut tx, profile, input, kind, &state).await?;
            tx.commit().await.map_err(unavailable)?;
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
            .map_err(unavailable)?;
            if !ready {
                return Err(Failure::Rejected);
            }
            let outcome = disposition(&mut tx, &record, input.qos, kind == "recover").await?;
            (Some(record), outcome)
        }
        Err(_) if input.retained => return Err(Failure::Rejected),
        Err(_) => (None, "unsupported"),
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
            disposition)
        VALUES (
            $1,
            $2,
            $3,
            $4,
            $5,
            $6,
            $7)
        RETURNING ordinal
        " })
    .bind(key.map(|id| id.ring()))
    .bind(key.map(|id| i64::from(id.boot().get())))
    .bind(key.map(|id| i64::from(id.sequence())))
    .bind(kind)
    .bind(i16::from(input.qos))
    .bind(input.payload)
    .bind(outcome)
    .fetch_one(&mut *tx)
    .await
    .map_err(unavailable)?;
    tx.commit().await.map_err(unavailable)?;
    Ok(record
        .filter(|_| input.qos == 1)
        .map(|r| (ordinal, r.receipt(outcome == "conflict"))))
}
