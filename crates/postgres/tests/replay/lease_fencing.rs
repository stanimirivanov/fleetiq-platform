//! Exercise the application schedules against actual claims, quarantine and publication.
use super::{
    PgPool, PostgresReplayRepository, ReplayEffects, ReplayLease, ReplayRepository, ReplayWork,
    committed_snapshot, completion_effects, expire, pending_snapshot, replay_snapshot, seed,
};
use fleetiq_ingestion::{
    REPLAY_STATE_LIMIT, ReplayExecutor, ReplayFailure, ReplayTick, ReplayWorker,
};
use std::{pin::pin, time::Duration};
use tokio::{sync::Notify, time::timeout};

#[derive(Debug, Clone, Copy)]
enum Evidence {
    Rejected,
    Invalid,
    Valid,
}

struct Gate<'a> {
    expected: &'a ReplayWork,
    entered: Notify,
    release: Notify,
    evidence: Evidence,
}

impl<'a> Gate<'a> {
    fn new(expected: &'a ReplayWork, evidence: Evidence) -> Self {
        Self {
            expected,
            entered: Notify::new(),
            release: Notify::new(),
            evidence,
        }
    }
}

impl ReplayExecutor for Gate<'_> {
    async fn execute(&self, input: &ReplayWork) -> Result<ReplayEffects, ReplayFailure> {
        assert_eq!(input, self.expected);
        self.entered.notify_one();
        self.release.notified().await;
        match self.evidence {
            Evidence::Rejected => Err(ReplayFailure::Rejected),
            Evidence::Invalid => Ok(ReplayEffects {
                outputs: vec![],
                state: vec![0; REPLAY_STATE_LIMIT + 1],
            }),
            Evidence::Valid => Ok(completion_effects()),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Order {
    StaleFirst,
    WinnerFirst,
}

async fn lease_metadata(pool: &PgPool, work: &ReplayWork) -> (i64, i32) {
    sqlx::query_as(indoc::indoc! { r"
        SELECT lease_until_ms,
            attempts
        FROM ingestion.replay_work
        WHERE tenant_id = $1
            AND message_id = $2
        " })
    .bind(work.message().tenant_id().as_str())
    .bind(work.message().id().as_str())
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn race(pool: PgPool, evidence: Evidence, order: Order) {
    let repo = PostgresReplayRepository::new(pool.clone());
    let work = repo.enqueue(&seed(&pool).await).await.unwrap().unwrap();
    // Bound the schedule inside B's real 30-second lease. No timeout drives expiry.
    let schedule = async {
        let first = Gate::new(&work, evidence);
        let second = Gate::new(&work, Evidence::Valid);
        let a = ReplayWorker::new(&repo, &first);
        let b = ReplayWorker::new(&repo, &second);
        let mut stale = pin!(a.run_once());
        let mut winner = pin!(b.run_once());
        tokio::select! {
            () = first.entered.notified() => {}
            tick = &mut stale => panic!("A returned before execution: {tick:?}"),
        }
        assert_eq!(
            replay_snapshot(&pool, &work).await.unwrap(),
            pending_snapshot(1)
        );
        assert_eq!(b.run_once().await.unwrap(), ReplayTick::Idle);
        expire(
            &pool,
            &ReplayLease {
                work: work.clone(),
                generation: 1,
            },
        )
        .await;
        tokio::select! {
            () = second.entered.notified() => {}
            tick = &mut winner => panic!("B returned before execution: {tick:?}"),
        }
        assert_eq!(
            replay_snapshot(&pool, &work).await.unwrap(),
            pending_snapshot(2)
        );

        let reject = async {
            let before = replay_snapshot(&pool, &work).await.unwrap();
            let lease_before = lease_metadata(&pool, &work).await;
            first.release.notify_one();
            let tick = stale.await.unwrap();
            assert_eq!(tick, ReplayTick::LostLease);
            assert_eq!(replay_snapshot(&pool, &work).await.unwrap(), before);
            assert_eq!(lease_metadata(&pool, &work).await, lease_before);
            tick
        };
        let finish = async {
            second.release.notify_one();
            let tick = winner.await.unwrap();
            assert_eq!(tick, ReplayTick::Completed);
            assert_eq!(
                replay_snapshot(&pool, &work).await.unwrap(),
                committed_snapshot(&work, 2)
            );
            tick
        };
        let (a_tick, b_tick) = match order {
            Order::StaleFirst => (reject.await, finish.await),
            Order::WinnerFirst => {
                let committed = finish.await;
                (reject.await, committed)
            }
        };
        assert_eq!(b.run_once().await.unwrap(), ReplayTick::Idle);
        let after = replay_snapshot(&pool, &work).await.unwrap();
        assert_eq!(after, committed_snapshot(&work, 2));
        let attempts = sqlx::query!(
            r"
            SELECT generation,
                outcome,
                closed_at_ms,
                worker_elapsed_us
            FROM ingestion.replay_attempts
            ORDER BY generation
            "
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(attempts.len(), 2);
        let lost = &attempts[0];
        let won = &attempts[1];
        assert_eq!(lost.generation, 1);
        assert!(
            lost.outcome.is_none()
                && lost.closed_at_ms.is_none()
                && lost.worker_elapsed_us.is_none()
        );
        assert_eq!(won.generation, 2);
        assert_eq!(won.outcome.as_deref(), Some("completed"));
        assert!(won.closed_at_ms.is_some() && won.worker_elapsed_us.is_some());
        println!(
            "replay-fence {evidence:?} {order:?} generation={} a={a_tick:?} b={b_tick:?} checkpoint={}",
            after.completion_generation, after.checkpoint_sequence
        );
    };
    timeout(Duration::from_secs(10), schedule)
        .await
        .expect("lease schedule did not finish inside the live lease");
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn stale_rejection_before_commit_returns_lost_lease(pool: PgPool) {
    race(pool, Evidence::Rejected, Order::StaleFirst).await;
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn stale_rejection_after_commit_returns_lost_lease(pool: PgPool) {
    race(pool, Evidence::Rejected, Order::WinnerFirst).await;
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn stale_invalid_effects_before_commit_returns_lost_lease(pool: PgPool) {
    race(pool, Evidence::Invalid, Order::StaleFirst).await;
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn stale_invalid_effects_after_commit_returns_lost_lease(pool: PgPool) {
    race(pool, Evidence::Invalid, Order::WinnerFirst).await;
}
