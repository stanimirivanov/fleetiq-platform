//! Completion owns replay until its transaction ends once it validates the lease under lock.

use super::{
    ReplaySnapshot, committed_snapshot, completion_effects, pending_snapshot, replay_snapshot,
    seed_replay,
};
use fleetiq_ingestion::{ReplayLease, ReplayRepository};
use fleetiq_postgres::{PostgresReplayError, PostgresReplayRepository, PostgresRepositoryError};
use sqlx::{PgConnection, PgPool};
use std::{fmt::Display, future::Future, time::Duration};
use tokio::time::{interval, timeout};

const PHASE_TIMEOUT: Duration = Duration::from_secs(5);
const LEASE_EXPIRY_TIMEOUT: Duration = Duration::from_secs(40);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn recovery_skips_an_expired_replay_lease_while_completion_holds_the_lock(pool: PgPool) {
    let repo = PostgresReplayRepository::new(pool.clone());
    let lease = claim_fixture(&pool, &repo).await;
    let mut observer = phase("acquiring the observer", PHASE_TIMEOUT, pool.acquire())
        .await
        .unwrap();
    let (_, completed) = complete_through_expiry(&pool, &repo, &lease, &mut observer).await;
    assert!(
        completed.unwrap(),
        "worker A did not complete under its original lease"
    );
    assert_eq!(
        phase(
            "reading the committed snapshot",
            PHASE_TIMEOUT,
            replay_snapshot(&mut *observer, &lease.work)
        )
        .await
        .unwrap(),
        committed_snapshot(&lease.work, lease.generation),
    );
    let timing = sqlx::query!(
        "SELECT outcome, closed_at_ms, worker_elapsed_us FROM ingestion.replay_attempts"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(timing.outcome.as_deref(), Some("completed"));
    assert!(timing.closed_at_ms.is_some());
    assert!(timing.worker_elapsed_us.is_none());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn recovery_reclaims_an_expired_replay_turn_after_completion_rolls_back(pool: PgPool) {
    let repo = PostgresReplayRepository::new(pool.clone());
    phase(
        "installing the checkpoint fault",
        PHASE_TIMEOUT,
        install_checkpoint_fault(&pool),
    )
    .await
    .unwrap();
    let lease = claim_fixture(&pool, &repo).await;

    let mut observer = phase("acquiring the observer", PHASE_TIMEOUT, pool.acquire())
        .await
        .unwrap();
    let (before, completed) = complete_through_expiry(&pool, &repo, &lease, &mut observer).await;
    let error = completed.expect_err("worker A should fail at the injected checkpoint trigger");
    let PostgresReplayError::Repository(PostgresRepositoryError::Database(sqlx::Error::Database(
        error,
    ))) = error
    else {
        panic!("worker A returned an unexpected completion error: {error:?}");
    };
    assert_eq!(error.code().as_deref(), Some("Z0499"));
    assert_eq!(error.message(), "fixture replay checkpoint rollback");

    assert_eq!(
        phase(
            "waiting for the replay work row lock to be released",
            PHASE_TIMEOUT,
            wait_for_unlocked_generation(&mut observer, &lease),
        )
        .await
        .unwrap(),
        lease.generation,
    );
    assert_eq!(
        phase(
            "reading the rolled-back snapshot before reclaim",
            PHASE_TIMEOUT,
            replay_snapshot(&mut *observer, &lease.work),
        )
        .await
        .unwrap(),
        before,
        "worker A's rollback changed the pending replay snapshot"
    );

    phase(
        "removing the checkpoint fault",
        PHASE_TIMEOUT,
        sqlx::raw_sql(indoc::indoc! { r"
            DROP TRIGGER fixture_replay_checkpoint_rollback ON ingestion.replay_sessions;

            DROP FUNCTION ingestion.fixture_replay_checkpoint_rollback ();
            " })
        .execute(&pool),
    )
    .await
    .unwrap();
    let recovered = phase("worker B's reclaim", PHASE_TIMEOUT, repo.claim())
        .await
        .unwrap()
        .expect("worker B should reclaim the rolled-back turn");
    assert_eq!(recovered.work, lease.work);
    assert!(recovered.generation > lease.generation);
    let (batch, state) = completion_effects().batch(&recovered.work).unwrap();
    assert!(
        phase(
            "worker B's completion",
            PHASE_TIMEOUT,
            repo.complete(&recovered, &batch, &state),
        )
        .await
        .unwrap()
    );
    assert_eq!(
        phase(
            "reading worker B's committed snapshot",
            PHASE_TIMEOUT,
            replay_snapshot(&mut *observer, &recovered.work),
        )
        .await
        .unwrap(),
        committed_snapshot(&recovered.work, recovered.generation),
    );
}

async fn claim_fixture(pool: &PgPool, repo: &PostgresReplayRepository) -> ReplayLease {
    let work = timeout(PHASE_TIMEOUT, seed_replay(pool, &["tenant-a"]))
        .await
        .expect("seeding the replay fixture timed out");
    let accepted = phase("enqueuing the turn", PHASE_TIMEOUT, repo.enqueue(&work))
        .await
        .unwrap()
        .unwrap();
    let lease = phase("worker A's initial claim", PHASE_TIMEOUT, repo.claim())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lease.work, accepted);
    lease
}

async fn complete_through_expiry(
    pool: &PgPool,
    repo: &PostgresReplayRepository,
    lease: &ReplayLease,
    observer: &mut PgConnection,
) -> (ReplaySnapshot, Result<bool, PostgresReplayError>) {
    let (batch, state) = completion_effects().batch(&lease.work).unwrap();
    let (barrier, controller_pid) = phase(
        "acquiring the result-marker barrier",
        PHASE_TIMEOUT,
        async {
            let mut barrier = pool.begin().await?;
            sqlx::query!("LOCK TABLE ingestion.decoded_message_results IN SHARE MODE")
                .execute(&mut *barrier)
                .await?;
            let pid = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
                .fetch_one(&mut *barrier)
                .await?;
            Ok::<_, sqlx::Error>((barrier, pid))
        },
    )
    .await
    .unwrap();

    let worker_a = repo.clone();
    let original_lease = lease.clone();
    let mut completion =
        tokio::spawn(async move { worker_a.complete(&original_lease, &batch, &state).await });
    let while_parked = observe_recovery(observer, controller_pid, lease, repo).await;

    // Collect phase failures while parked. Release and join A before reporting any of them.
    let released = phase(
        "releasing the result-marker barrier",
        PHASE_TIMEOUT,
        barrier.rollback(),
    )
    .await;
    let completed = if let Ok(joined) = timeout(PHASE_TIMEOUT, &mut completion).await {
        joined.map_err(|error| error.to_string())
    } else {
        completion.abort();
        let cancelled = timeout(PHASE_TIMEOUT, completion).await;
        Err(format!(
            "joining worker A timed out after release; cancellation: {cancelled:?}"
        ))
    };

    let (before, claim, after) = while_parked.unwrap_or_else(|error| {
        panic!("{error}; barrier release: {released:?}; worker A after release: {completed:?}")
    });
    released.unwrap();
    assert_eq!(before, pending_snapshot(lease.generation));
    assert!(
        claim.is_none(),
        "worker B claimed the locked replay turn: {claim:?}"
    );
    assert_eq!(
        after, before,
        "recovery changed the durable snapshot while A was parked"
    );
    (before, completed.unwrap())
}

async fn install_checkpoint_fault(pool: &PgPool) -> sqlx::Result<()> {
    // Defer this AFTER UPDATE trigger until commit so every completion write runs first.
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.fixture_replay_checkpoint_rollback ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            RAISE EXCEPTION 'fixture replay checkpoint rollback'
                USING ERRCODE = 'Z0499';
        END;
        $$;

        CREATE CONSTRAINT TRIGGER fixture_replay_checkpoint_rollback
            AFTER UPDATE ON ingestion.replay_sessions DEFERRABLE INITIALLY DEFERRED
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.fixture_replay_checkpoint_rollback ();
        " })
    .execute(pool)
    .await?;
    Ok(())
}

async fn wait_for_unlocked_generation(
    observer: &mut PgConnection,
    lease: &ReplayLease,
) -> sqlx::Result<i64> {
    // Each probe takes and releases the work-row lock in its own statement, independently of claim.
    let mut ticks = interval(POLL_INTERVAL);
    loop {
        ticks.tick().await;
        if let Some(generation) = sqlx::query_scalar!(
            r"
            SELECT generation
            FROM ingestion.replay_work
            WHERE tenant_id = $1
                AND message_id = $2
            FOR UPDATE
                SKIP LOCKED
            ",
            lease.work.message().tenant_id().as_str(),
            lease.work.message().id().as_str()
        )
        .fetch_optional(&mut *observer)
        .await?
        {
            return Ok(generation);
        }
    }
}

async fn observe_recovery(
    observer: &mut PgConnection,
    controller_pid: i32,
    lease: &ReplayLease,
    repo: &PostgresReplayRepository,
) -> Result<(ReplaySnapshot, Option<ReplayLease>, ReplaySnapshot), String> {
    let worker_a_pid = phase(
        "observing worker A's blocked marker insert",
        PHASE_TIMEOUT,
        async {
            let mut ticks = interval(POLL_INTERVAL);
            loop {
                ticks.tick().await;
                if let Some(pid) = parked_completion(observer, controller_pid).await? {
                    return Ok::<_, sqlx::Error>(pid);
                }
            }
        },
    )
    .await?;
    if phase(
        "reading worker A's live lease",
        PHASE_TIMEOUT,
        lease_expired(observer, lease),
    )
    .await?
    {
        return Err("worker A's lease had expired before the live observation".to_owned());
    }
    phase(
        "waiting for worker A's lease to expire",
        LEASE_EXPIRY_TIMEOUT,
        async {
            let mut ticks = interval(POLL_INTERVAL);
            loop {
                ticks.tick().await;
                if lease_expired(observer, lease).await? {
                    return Ok::<_, sqlx::Error>(());
                }
            }
        },
    )
    .await?;

    let before = phase(
        "reading the pre-claim snapshot",
        PHASE_TIMEOUT,
        replay_snapshot(&mut *observer, &lease.work),
    )
    .await?;
    let claim = phase("worker B's recovery claim", PHASE_TIMEOUT, repo.claim()).await?;
    let after = phase(
        "reading the post-claim snapshot",
        PHASE_TIMEOUT,
        replay_snapshot(&mut *observer, &lease.work),
    )
    .await?;
    if phase(
        "checking worker A is still parked",
        PHASE_TIMEOUT,
        parked_completion(observer, controller_pid),
    )
    .await?
        != Some(worker_a_pid)
    {
        return Err("worker A's marker insert stopped waiting during recovery".to_owned());
    }
    Ok((before, claim, after))
}

async fn parked_completion(
    observer: &mut PgConnection,
    controller_pid: i32,
) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar!(
        r#"
        SELECT activity.pid AS "pid!"
        FROM pg_stat_activity AS activity
            JOIN pg_locks AS lock ON lock.pid = activity.pid
        WHERE activity.datname = current_database()
            AND lock.locktype = 'relation'
            AND lock.relation = 'ingestion.decoded_message_results'::regclass
            AND lock.mode = 'RowExclusiveLock'
            AND NOT lock.granted
            AND $1 = ANY (pg_blocking_pids (activity.pid))
        "#,
        controller_pid
    )
    .fetch_optional(observer)
    .await
}

async fn lease_expired(observer: &mut PgConnection, lease: &ReplayLease) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"
        SELECT lease_until_ms <= floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint AS "expired!"
        FROM ingestion.replay_work
        WHERE tenant_id = $1
            AND message_id = $2
            AND session_id = $3
            AND SEQUENCE =
                $4
                AND generation = $5
                AND status = 'pending'
                AND lease_until_ms IS NOT NULL
        "#,
        lease.work.message().tenant_id().as_str(),
        lease.work.message().id().as_str(),
        &lease.work.context().session,
        i64::from(lease.work.context().sequence),
        lease.generation
    )
    .fetch_one(observer)
    .await
}

async fn phase<T, E: Display>(
    name: &str,
    deadline: Duration,
    operation: impl Future<Output = Result<T, E>>,
) -> Result<T, String> {
    timeout(deadline, operation)
        .await
        .map_err(|_| format!("{name} timed out"))?
        .map_err(|error| format!("{name}: {error}"))
}
