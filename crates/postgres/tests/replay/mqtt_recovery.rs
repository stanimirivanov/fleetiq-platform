//! Independent PostgreSQL faults at the repository boundary.
use super::super::mqtt_fixture::overlapping_bindings;
use super::*;
use fleetiq_postgres::PostgresReplayError;
use std::time::Duration;

async fn hold_commit(pool: &PgPool) -> (sqlx::Transaction<'static, sqlx::Postgres>, i32) {
    // A deferred trigger runs inside COMMIT, after all acceptance statements.
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.park_commit ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            PERFORM pg_advisory_xact_lock(731);
            RETURN NEW;
        END
        $$;

        CREATE CONSTRAINT TRIGGER park_commit
            AFTER INSERT ON ingestion.mqtt_origins DEFERRABLE INITIALLY DEFERRED
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.park_commit ();
        " })
    .execute(pool)
    .await
    .unwrap();
    let mut controller = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(731)")
        .execute(&mut *controller)
        .await
        .unwrap();
    let pid = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
        .fetch_one(&mut *controller)
        .await
        .unwrap();
    (controller, pid)
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn cancellation_during_commit_recovers_only_the_original_receipt(pool: PgPool) {
    let b = binding(&pool).await;
    let (controller, pid) = hold_commit(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    let first = repo.accept_mqtt(&b, A, UnixTimeMillis::new(1000));
    // Drop the caller before PostgreSQL can decide the outcome. A fresh
    // transaction must resolve uncertainty even if it races the commit.
    let parked = blocked_backend(&pool, pid, "advisory");
    tokio::select! {
        _ = first => panic!("acceptance returned before commit"),
        result = tokio::time::timeout(Duration::from_secs(20), parked) => {
            result.expect("commit did not park");
        }
    }
    assert_eq!(Counts::read(&pool).await, Counts::expected(0, 0));
    controller.commit().await.unwrap();
    let recovered = PostgresReplayRepository::new(pool.clone())
        .accept_mqtt(&b, A, UnixTimeMillis::new(2000))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered.received_at().get(), 1000);
    assert_eq!(recovered.id().as_str(), ID_A);
    complete_once(&pool, &b, A, ID_A, 1000).await;
    assert_eq!(Counts::read(&pool).await, Counts::expected(1, 1));
}

async fn database_time(pool: &PgPool) -> UnixTimeMillis {
    UnixTimeMillis::new(
        sqlx::query_scalar("SELECT floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint")
            .fetch_one(pool)
            .await
            .unwrap(),
    )
}

// Bulk load unrelated, eligible single-turn sessions without spending the
// age budget on hundreds of client round trips. Keep all constraints active.
async fn preload(pool: &PgPool, events: i32, size: i32, shortfall: i32) {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(indoc::indoc! { r"
        INSERT INTO ingestion.replay_sessions (
            tenant_id,
            session_id,
            device_asset_id,
            protocol_package_id,
            protocol_package_version,
            artifact_sha256,
            wit_world,
            admission_policy,
            execution_policy,
            execution_sha256)
        SELECT tenant_id,
            'backlog-' || n,
            'device-a',
            protocol_package_id,
            protocol_package_version,
            artifact_sha256,
            'identity-v1',
            1,
            1,
            $2
        FROM metadata.protocol_package_releases
            CROSS JOIN generate_series(1, $1) AS series (n)
        WHERE tenant_id = 'tenant-a'
        " })
    .bind(events)
    .bind(replay_fingerprint().as_slice())
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(indoc::indoc! { r"
        INSERT INTO ingestion.accepted_messages (
            tenant_id,
            message_id,
            device_asset_id,
            protocol_package_id,
            protocol_package_version,
            received_at_ms,
            payload)
        SELECT tenant_id,
            session_id,
            device_asset_id,
            protocol_package_id,
            protocol_package_version,
            floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint,
            repeat('x', $1 - CASE WHEN session_id = 'backlog-1' THEN
                    $2
                ELSE
                    0
                END)::bytea
        FROM ingestion.replay_sessions
        " })
    .bind(size)
    .bind(shortfall)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO ingestion.replay_work (
            tenant_id,
            message_id,
            session_id,
            SEQUENCE,
            pre_state
        )
        SELECT tenant_id,
            session_id,
            session_id,
            1,
            ''::bytea
        FROM ingestion.replay_sessions;
        " })
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn concurrent_new_events_cannot_both_spend_the_last_frame_bytes(pool: PgPool) {
    let b = binding(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    // 1,000 MQTT v1 frames alone cannot reach 1 MiB. Share the tenant
    // budget with generic protocol sessions leaving exactly 26 bytes.
    preload(&pool, 16, 65_536, 26).await;
    let now = database_time(&pool).await;
    let (controller, pid) = hold_commit(&pool).await;
    let (send, ready) = tokio::sync::oneshot::channel();
    let observe = async {
        let winner = blocked_backend(&pool, pid, "advisory").await;
        send.send(()).unwrap();
        blocked_backend(&pool, winner, "advisory").await;
        controller.commit().await.unwrap();
    };
    let second = async {
        ready.await.unwrap();
        repo.accept_mqtt(&b, C, now).await
    };
    let ((), first, second) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(observe, repo.accept_mqtt(&b, A, now), second)
    })
    .await
    .expect("contenders did not serialize");
    assert_eq!(first.unwrap().unwrap().id().as_str(), ID_A);
    assert!(matches!(second, Err(PostgresReplayError::Backpressure)));
    let retry = repo.accept_mqtt(&b, A, now).await.unwrap().unwrap();
    assert_eq!(retry.id().as_str(), ID_A);
    let mut expected = Counts::expected(17, 0);
    expected.origins = 1;
    assert_eq!(Counts::read(&pool).await, expected);
}

fn numbered_frame(index: u16) -> Vec<u8> {
    let mut frame = A.to_vec();
    frame[15..17].copy_from_slice(&index.to_be_bytes());
    frame
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn full_tenant_still_confirms_retries_and_allows_other_tenants(pool: PgPool) {
    let (a, b) = overlapping_bindings(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    preload(&pool, 999, 26, 0).await;
    let now = database_time(&pool).await;
    let first = repo.accept_mqtt(&a, A, now).await.unwrap().unwrap();
    assert_eq!(first.id().as_str(), ID_A);
    assert!(matches!(
        repo.accept_mqtt(&a, C, now).await,
        Err(PostgresReplayError::Backpressure)
    ));
    let retry = repo.accept_mqtt(&a, A, now).await.unwrap().unwrap();
    assert_eq!(retry.id(), first.id());
    let other = repo.accept_mqtt(&b, A, now).await.unwrap().unwrap();
    assert_ne!(other.id(), first.id());
    let mut expected = Counts::expected(1001, 0);
    expected.origins = 2;
    assert_eq!(Counts::read(&pool).await, expected);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn finite_hot_tenant_and_poison_leave_other_sessions_recoverable(pool: PgPool) {
    let (a, b) = overlapping_bindings(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    let now = database_time(&pool).await;
    let poison = repo.accept_mqtt(&a, A, now).await.unwrap().unwrap();
    let lease = repo.claim().await.unwrap().unwrap();
    assert_eq!(lease.work.message().id(), poison.id());
    assert!(repo.poison(&lease).await.unwrap());
    let retry = repo.accept_mqtt(&a, A, now).await.unwrap().unwrap();
    assert_eq!(retry.received_at(), now);
    assert_eq!(retry.id(), poison.id());

    let waiting = repo.accept_mqtt(&b, A, now).await.unwrap().unwrap();
    let mut pending = std::collections::BTreeSet::from([waiting.id().clone()]);
    let mut other_turn = None;
    let start = std::time::Instant::now();
    for turn in 1..=17 {
        if turn <= 16 {
            let frame = numbered_frame(turn);
            let fresh = repo.accept_mqtt(&a, &frame, now).await.unwrap().unwrap();
            assert!(pending.insert(fresh.id().clone()));
        }
        let lease = repo.claim().await.unwrap().unwrap();
        let message = lease.work.message();
        assert!(pending.remove(message.id()));
        if message.id() == waiting.id() {
            assert_eq!(message.tenant_id(), &b.fields().route.route.tenant_id);
            other_turn = Some((turn, start.elapsed()));
        } else {
            assert_eq!(message.tenant_id(), &a.fields().route.route.tenant_id);
        }
        complete_gateway_lease(&repo, &lease).await;
    }
    // Record scheduling bias without requiring a future fairer scheduler
    // to repeat it. Every healthy event must drain within the finite burst.
    let (turn, wait) = other_turn.expect("tenant-b was never served");
    println!(
        "tenant-b claimed on turn {turn}/17 after {wait:?}, drained in {:?}",
        start.elapsed()
    );
    assert!(pending.is_empty());
    assert!(repo.claim().await.unwrap().is_none());
    assert_eq!(Counts::read(&pool).await, Counts::expected(18, 17));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn a_frame_one_byte_over_budget_leaves_no_partial_session(pool: PgPool) {
    let b = binding(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    preload(&pool, 16, 65_536, 25).await;
    let now = database_time(&pool).await;
    assert!(matches!(
        repo.accept_mqtt(&b, A, now).await,
        Err(PostgresReplayError::Backpressure)
    ));
    let mut expected = Counts::expected(16, 0);
    expected.origins = 0;
    assert_eq!(Counts::read(&pool).await, expected);
}
