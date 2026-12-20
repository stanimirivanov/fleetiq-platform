//! Scripted HTTP outcomes at the production payload and delivery-store boundary.
use super::*;

const DESTINATION: [u8; 32] = [7; 32];

async fn set_clock(pool: &PgPool, ms: i64) {
    sqlx::query("UPDATE schedule.clock SET instant = to_timestamp($1::bigint / 1000.0)")
        .bind(ms)
        .execute(pool)
        .await
        .unwrap();
}

async fn worker_pool(pool: &PgPool, origin: i64) -> PgPool {
    sqlx::raw_sql(indoc::indoc! {r"
        CREATE SCHEMA schedule;

        CREATE TABLE schedule.clock AS
        SELECT clock_timestamp() AS instant;

        CREATE FUNCTION schedule.clock_timestamp ()
            RETURNS TIMESTAMPTZ
            LANGUAGE sql
            AS $$
            SELECT instant
            FROM schedule.clock
        $$;
    "})
    .execute(pool)
    .await
    .unwrap();
    set_clock(pool, origin).await;
    // Only the delivery pool resolves the unqualified database clock here.
    // Listing pg_catalog explicitly prevents its implicit first-place lookup.
    let options = pool
        .connect_options()
        .as_ref()
        .clone()
        .options([("search_path", "schedule,pg_catalog,public")]);
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap()
}

struct Schedule {
    pool: PgPool,
    work: PostgresAlertDelivery,
    origin: i64,
    expected: DeliveryState,
    labels: Value,
}

impl Schedule {
    async fn start(pool: &PgPool) -> Self {
        let start = publish_firing(pool).await;
        let origin = start + 1000;
        let worker = worker_pool(pool, origin).await;
        let work = PostgresAlertDelivery::new(worker.clone());
        work.seed(&DESTINATION).await.unwrap();
        // Migration 0049 bound the default to the system clock before fixture setup.
        sqlx::query("UPDATE analytics.alert_notification_delivery SET next_attempt_at = schedule.clock_timestamp()")
            .execute(pool)
            .await
            .unwrap();
        let schedule = Self {
            pool: worker,
            work,
            origin,
            expected: DeliveryState {
                generation: 0,
                firing_version: 1,
                target_version: 1,
                accepted_version: 0,
                attempts: 0,
                lease_until: None,
                next_attempt_at: 0,
                resolved_until: None,
                last_failure: None,
            },
            labels: Value::Null,
        };
        schedule.check(0, "seed").await;
        schedule
    }

    async fn check(&self, at: i64, action: &str) {
        let mut observed = state(&self.pool).await;
        observed.lease_until = observed.lease_until.map(|ms| ms - self.origin);
        observed.next_attempt_at -= self.origin;
        observed.resolved_until = observed.resolved_until.map(|ms| ms - self.origin);
        assert_eq!(observed, self.expected, "{action} at {at} ms");
    }

    async fn idle(&self, at: i64) {
        set_clock(&self.pool, self.origin + at).await;
        assert!(
            self.work.claim(&DESTINATION).await.unwrap().is_none(),
            "unexpected claim at {at} ms"
        );
        self.check(at, "idle").await;
    }

    async fn submit(&mut self, at: i64, generation: i64, attempts: i32) -> AlertNotificationLease {
        set_clock(&self.pool, self.origin + at).await;
        let lease = self
            .work
            .claim(&DESTINATION)
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("missing claim at {at} ms"));
        self.expected.generation = generation;
        self.expected.attempts = attempts;
        self.expected.lease_until = Some(at + 30_000);
        self.check(at, "claim").await;
        assert_eq!(lease.destination, DESTINATION);
        assert_eq!(lease.generation, generation);
        let [alert]: [Value; 1] =
            serde_json::from_slice(&payload::encode(&lease).unwrap()).unwrap();
        if self.expected.target_version == 1 {
            assert_firing_identity(&alert, self.origin - 1000);
            assert_eq!(event_ms(&alert, "endsAt") - self.origin, at + 120_000);
            self.labels = alert["labels"].clone();
        } else {
            assert_eq!(alert["labels"], self.labels);
            assert_eq!(event_ms(&alert, "startsAt") - self.origin, 0);
            assert_eq!(event_ms(&alert, "endsAt") - self.origin, 1000);
            assert_eq!(alert["annotations"]["fleetiq_transition"], "2");
            assert_eq!(alert["annotations"]["fleetiq_phase"], "resolved");
        }
        lease
    }

    async fn finish(
        &self,
        at: i64,
        lease: AlertNotificationLease,
        outcome: Result<(), AlertDeliveryFailure>,
        saved: bool,
    ) {
        set_clock(&self.pool, self.origin + at).await;
        assert_eq!(
            self.work.finish(&lease, outcome).await.unwrap(),
            saved,
            "finish generation {} at {at} ms",
            lease.generation
        );
        self.check(at, "finish").await;
    }

    async fn lost(&mut self, at: i64, lease: AlertNotificationLease, due: i64) {
        self.expected.lease_until = None;
        self.expected.next_attempt_at = due;
        self.expected.last_failure = Some("transport".into());
        self.finish(at, lease, Err(AlertDeliveryFailure::Transport), true)
            .await;
    }

    async fn accepted(&mut self, at: i64, lease: AlertNotificationLease, due: i64) {
        self.expected.accepted_version = self.expected.target_version;
        self.expected.attempts = 0;
        self.expected.lease_until = None;
        self.expected.next_attempt_at = due;
        self.expected.last_failure = None;
        self.finish(at, lease, Ok(()), true).await;
    }
}

// Times are milliseconds after the firing event. Each replay starts in its
// own migrated database, with the same observations through the retry at 67s.
async fn reconcile(pool: &PgPool, late: Result<(), AlertDeliveryFailure>) -> Schedule {
    let mut s = Schedule::start(pool).await;
    let first = s.submit(0, 1, 1).await;
    s.lost(1000, first, 3000).await;
    s.idle(2999).await;
    let retry = s.submit(3000, 2, 2).await;
    s.accepted(3000, retry, 33_000).await;

    append_evidence(pool, "resolved", s.origin, Some("49")).await;
    assert!(
        PostgresAlertLifecycle::new(pool.clone())
            .advance_one()
            .await
            .unwrap()
    );
    s.check(3000, "publish resolution").await;
    s.expected.target_version = 2;
    let stale = s.submit(4000, 3, 1).await;
    s.idle(33_999).await;
    let replacement = s.submit(34_000, 4, 2).await;
    s.finish(34_001, stale, late, false).await;

    // First acceptance fixes the horizon. Neither losing a reconciliation
    // response nor accepting the retry may move it.
    s.expected.resolved_until = Some(215_000);
    s.accepted(35_000, replacement, 65_000).await;
    s.idle(64_999).await;
    let healing = s.submit(65_000, 5, 1).await;
    s.lost(65_000, healing, 67_000).await;
    s.idle(66_999).await;
    let retry = s.submit(67_000, 6, 2).await;
    s.accepted(67_000, retry, 97_000).await;
    s
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn notification_retry_and_reconciliation_before_deadline(pool: PgPool) {
    let mut s = reconcile(&pool, Ok(())).await;
    let last = s.submit(214_999, 7, 1).await;
    s.accepted(214_999, last, 244_999).await;
    s.pool.close().await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn notification_reconciliation_stops_at_and_after_deadline(pool: PgPool) {
    // A prior claim at -1 ms would mask a broken deadline with a live lease
    // or a new backoff. Leave this position due and unleased for both probes.
    let s = reconcile(&pool, Err(AlertDeliveryFailure::Transport)).await;
    s.idle(215_000).await;
    s.idle(215_001).await;
    s.pool.close().await;
}
