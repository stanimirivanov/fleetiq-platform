//! Completion owns replay through commit once it validates the lease under lock.

use super::{
    ReplaySnapshot, committed_snapshot, completion_effects, pending_snapshot, read_replay_snapshot,
    seed_single_tenant,
};
use fleetiq_ingestion::{ReplayLease, ReplayRepository};
use fleetiq_postgres::PostgresReplayRepository;
use sqlx::{PgConnection, PgPool};
use std::{fmt::Display, future::Future, time::Duration};
use tokio::time::{interval, timeout};

const PHASE_TIMEOUT: Duration = Duration::from_secs(5);
const LEASE_EXPIRY_TIMEOUT: Duration = Duration::from_secs(40);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn recovery_skips_an_expired_replay_lease_while_completion_holds_the_lock(pool: PgPool) {
    let work = seed_single_tenant(&pool).await;
    let (batch, state) = completion_effects().batch(&work).unwrap();
    let repo = PostgresReplayRepository::new(pool.clone());
    assert!(
        phase("enqueuing the turn", PHASE_TIMEOUT, repo.enqueue(&work))
            .await
            .unwrap()
    );
    let lease = phase("worker A's initial claim", PHASE_TIMEOUT, repo.claim())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lease.work, work);

    let mut observer = phase("acquiring the observer", PHASE_TIMEOUT, pool.acquire())
        .await
        .unwrap();
    let (barrier, controller_pid) = phase(
        "acquiring the result-marker barrier",
        PHASE_TIMEOUT,
        async {
            let mut barrier = pool.begin().await?;
            sqlx::query("LOCK TABLE ingestion.decoded_message_results IN SHARE MODE")
                .execute(&mut *barrier)
                .await?;
            let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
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
    let observed = observe_recovery(&mut observer, controller_pid, &lease, &repo).await;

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

    let (before, claim, after) = observed.unwrap_or_else(|error| {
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
    assert!(
        completed.unwrap().unwrap(),
        "worker A did not complete under its original lease"
    );
    assert_eq!(
        phase(
            "reading the committed snapshot",
            PHASE_TIMEOUT,
            read_replay_snapshot(&mut *observer, &work)
        )
        .await
        .unwrap(),
        committed_snapshot(&work, lease.generation),
    );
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
        read_replay_snapshot(&mut *observer, &lease.work),
    )
    .await?;
    let claim = phase("worker B's recovery claim", PHASE_TIMEOUT, repo.claim()).await?;
    let after = phase(
        "reading the post-claim snapshot",
        PHASE_TIMEOUT,
        read_replay_snapshot(&mut *observer, &lease.work),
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
    sqlx::query_scalar(
        r"
        SELECT activity.pid
        FROM pg_stat_activity AS activity
        JOIN pg_locks AS lock ON lock.pid = activity.pid
        WHERE activity.datname = current_database()
          AND starts_with(ltrim(activity.query, E' \n\r\t'), 'INSERT INTO ingestion.decoded_message_results')
          AND lock.locktype = 'relation'
          AND lock.relation = 'ingestion.decoded_message_results'::regclass
          AND lock.mode = 'RowExclusiveLock' AND NOT lock.granted
          AND $1 = ANY(pg_blocking_pids(activity.pid))
        ",
    )
    .bind(controller_pid)
    .fetch_optional(observer)
    .await
}

async fn lease_expired(observer: &mut PgConnection, lease: &ReplayLease) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        r"
        SELECT lease_until_ms <= floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint
        FROM ingestion.replay_work
        WHERE tenant_id = $1 AND message_id = $2 AND session_id = $3 AND sequence = $4
          AND generation = $5 AND status = 'pending' AND lease_until_ms IS NOT NULL
        ",
    )
    .bind(lease.work.message.tenant_id().as_str())
    .bind(lease.work.message.id().as_str())
    .bind(&lease.work.session)
    .bind(i64::from(lease.work.sequence))
    .bind(lease.generation)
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
