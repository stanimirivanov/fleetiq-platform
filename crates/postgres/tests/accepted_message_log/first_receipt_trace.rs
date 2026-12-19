//! Opt-in conformance of two bounded receipt traces against the PostgreSQL adapter.

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::{sync::oneshot, time::timeout};

use super::*;

const EXACT: &str = include_str!("fixtures/exact.itf.json");
const CONFLICT: &str = include_str!("fixtures/conflict.itf.json");
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const TRACE_TIMEOUT: Duration = Duration::from_secs(20);

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
#[ignore = "opt-in PostgreSQL model trace"]
async fn replays_contested_exact_first_receipt(pool: PgPool) -> Result<(), Box<dyn Error>> {
    replay(&pool, EXACT).await.map(|_| ())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
#[ignore = "opt-in PostgreSQL model trace"]
async fn replays_contested_conflicting_first_receipt(pool: PgPool) -> Result<(), Box<dyn Error>> {
    replay(&pool, CONFLICT).await.map(|_| ())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
#[ignore = "opt-in PostgreSQL model trace negative control"]
async fn rejects_incorrect_contested_retry_outcome(pool: PgPool) -> Result<(), Box<dyn Error>> {
    let (expected, mut observed) = replay(&pool, EXACT).await?;
    // Feed the oracle a misclassified response after the real trace passed.
    let Some(result) = observed.get_mut("retry_result") else {
        return Err("missing observed retry result".into());
    };
    *result = json!("appended");
    let Err(error) = check_state(3, &expected, &observed) else {
        return Err("oracle accepted a second append".into());
    };
    assert!(error.to_string().starts_with("model mismatch at step 3:"));
    eprintln!("negative control rejected: {error}");
    eprintln!("FleetIQ control rejected");
    Ok(())
}

async fn replay(pool: &PgPool, fixture: &str) -> Result<(Value, Value), Box<dyn Error>> {
    let started = Instant::now();
    let model: Value = serde_json::from_str(fixture)?;
    let states = model
        .get("states")
        .and_then(Value::as_array)
        .filter(|states| states.len() == 4)
        .ok_or("expected four model states")?;
    let retry_kind = states
        .first()
        .and_then(|step| step.pointer("/state/retry"))
        .and_then(Value::as_str)
        .ok_or("missing model retry input")?;
    let original = pending_message(b"wire", "2026.09.1", 1_000);
    let retry = match retry_kind {
        "exact" => original.clone(),
        "conflict" => pending_message(b"changed", "2026.09.1", 2_000),
        _ => return Err("unsupported model retry input".into()),
    };
    let observed = timeout(
        TRACE_TIMEOUT,
        record_trace(pool, &original, &retry, retry_kind),
    )
    .await
    .map_err(|_| "receipt trace timed out")??;
    eprintln!(
        "FleetIQ trace {}",
        json!({"states": observed, "duration_ms": started.elapsed().as_millis()})
    );
    for (index, (step, actual)) in states.iter().zip(&observed).enumerate() {
        check_state(index, step, actual)?;
    }
    eprintln!(
        "first receipt trace ({retry_kind}): {} in {}ms",
        serde_json::to_string(&observed)?,
        started.elapsed().as_millis()
    );
    let committed_step = states.last().ok_or("missing committed step")?.clone();
    let [_, _, _, committed] = observed;
    Ok((committed_step, committed))
}

async fn record_trace(
    pool: &PgPool,
    original: &PendingAcceptedMessage,
    retry: &PendingAcceptedMessage,
    retry_kind: &str,
) -> Result<[Value; 4], Box<dyn Error>> {
    seed_communication_device(
        pool,
        original.tenant_id().as_str(),
        original.device_asset_id().as_str(),
    )
    .await?;
    // The test database owns this trigger. A real append has already inserted its
    // unique key when it parks here, while its transaction remains uncommitted.
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.park_first_receipt ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            PERFORM pg_advisory_xact_lock(623);
            RETURN NEW;
        END
        $$;

        CREATE TRIGGER park_first_receipt
            AFTER INSERT ON ingestion.accepted_messages
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.park_first_receipt ();
        " })
    .execute(pool)
    .await?;
    let mut controller = pool.begin().await?;
    sqlx::query!("SELECT pg_advisory_xact_lock(623)")
        .execute(&mut *controller)
        .await?;
    let controller_pid = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
        .fetch_one(&mut *controller)
        .await?;
    let initial = pending_state("initial", retry_kind, &read_receipt(pool, original).await?);
    let (begin_retry, retry_gate) = oneshot::channel();
    let log = PostgresAcceptedMessageLog::new(pool.clone());

    let release_first = async {
        let first_pid = wait_for_blocked_backend(pool, controller_pid, "advisory").await?;
        let held = pending_state(
            "first_parked",
            retry_kind,
            &read_receipt(pool, original).await?,
        );
        begin_retry.send(()).map_err(|()| "retry gate dropped")?;
        wait_for_blocked_backend(pool, first_pid, "transactionid").await?;
        let contested = pending_state(
            "retry_waiting",
            retry_kind,
            &read_receipt(pool, original).await?,
        );
        controller.commit().await?;
        Ok::<_, Box<dyn Error>>((held, contested))
    };
    let append_first = async { Ok::<_, Box<dyn Error>>(log.append(original).await?) };
    let append_retry = async {
        retry_gate.await?;
        Ok::<_, Box<dyn Error>>(log.append(retry).await)
    };
    let ((held, contested), first, second) =
        tokio::try_join!(release_first, append_first, append_retry)?;
    let original_message = original.clone().into_accepted_message();
    let first_result = match first {
        AcceptedMessageAppendOutcome::Appended(message) if message == original_message => {
            "appended"
        }
        _ => "unexpected_first_receipt",
    };
    let retry_result = match second {
        Ok(AcceptedMessageAppendOutcome::AlreadyPresent(message))
            if message == original_message =>
        {
            "already_present"
        }
        Ok(_) => "unexpected_retry_receipt",
        Err(PostgresAcceptedMessageLogError::IdentityCollision {
            tenant_id,
            message_id,
        }) if &tenant_id == original.tenant_id() && &message_id == original.id() => {
            "identity_collision"
        }
        Err(error) => return Err(error.into()),
    };
    let committed = json!({
        "phase": "committed",
        "retry": retry_kind,
        "receipt": read_receipt(pool, original).await?,
        "first_result": first_result,
        "retry_result": retry_result,
    });
    Ok([initial, held, contested, committed])
}

fn pending_state(phase: &str, retry_kind: &str, receipt: &str) -> Value {
    json!({
        "phase": phase,
        "retry": retry_kind,
        "receipt": receipt,
        "first_result": "pending",
        "retry_result": "pending",
    })
}

fn check_state(index: usize, step: &Value, actual: &Value) -> Result<(), Box<dyn Error>> {
    let expected = step.get("state").ok_or("trace step has no state")?;
    if expected != actual {
        eprintln!(
            "FleetIQ mismatch {}",
            json!({"step": index, "expected": expected, "observed": actual})
        );
        return Err(format!(
            "model mismatch at step {index}: expected {expected}, observed {actual}"
        )
        .into());
    }
    Ok(())
}

async fn wait_for_blocked_backend(
    pool: &PgPool,
    blocker: i32,
    lock_type: &str,
) -> Result<i32, Box<dyn Error>> {
    let waiting = async {
        loop {
            // Each query is a fresh statement, so activity state is never
            // cached inside the advisory-lock controller's transaction.
            let pid = sqlx::query_scalar!(
                r#"
                SELECT activity.pid AS "pid!"
                FROM pg_stat_activity AS activity
                    JOIN pg_locks AS lock ON lock.pid = activity.pid
                WHERE activity.datname = current_database()
                    AND lock.locktype = $1
                    AND NOT lock.granted
                    AND $2 = ANY (pg_blocking_pids (activity.pid))
                "#,
                lock_type,
                blocker
            )
            .fetch_optional(pool)
            .await?;
            if let Some(pid) = pid {
                return Ok::<_, sqlx::Error>(pid);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    Ok(timeout(LOCK_TIMEOUT, waiting)
        .await
        .map_err(|_| format!("did not observe {lock_type} lock wait"))??)
}

async fn read_receipt(pool: &PgPool, original: &PendingAcceptedMessage) -> sqlx::Result<String> {
    let rows = sqlx::query!(
        r#"
        SELECT device_asset_id,
            protocol_package_id,
            protocol_package_version,
            received_at_ms,
            payload
        FROM ingestion.accepted_messages
        WHERE tenant_id = $1
            AND message_id = $2
        "#,
        original.tenant_id().as_str(),
        original.id().as_str()
    )
    .fetch_all(pool)
    .await?;
    Ok(match rows.as_slice() {
        [] => "absent".into(),
        [receipt]
            if receipt.device_asset_id == original.device_asset_id().as_str()
                && receipt.protocol_package_id == original.protocol_package().id().as_str()
                && receipt.protocol_package_version
                    == original.protocol_package().version().as_str()
                && receipt.payload == original.payload().as_bytes() =>
        {
            format!("original_at_{}_ms", receipt.received_at_ms)
        }
        _ => "unexpected_durable_receipt".into(),
    })
}
