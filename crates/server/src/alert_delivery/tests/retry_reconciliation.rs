use super::*;
use crate::alerts::tests::{append_evidence, rule, setup};
use fleetiq_postgres::PostgresAlertLifecycle;
use serde_json::{Value, json};
use sqlx::PgPool;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};

#[derive(Debug, PartialEq, Eq)]
struct DeliveryState<T = i64> {
    generation: i64,
    firing_version: i64,
    target_version: i64,
    accepted_version: i64,
    attempts: i32,
    lease_until: Option<T>,
    next_attempt_at: T,
    resolved_until: Option<T>,
    last_failure: Option<String>,
}

async fn state(pool: &PgPool) -> DeliveryState {
    let rows = sqlx::query_as!(
        DeliveryState,
        r#"
        SELECT generation,
            firing_version,
            target_version,
            accepted_version,
            attempts,
            (extract(epoch FROM lease_until) * 1000)::bigint AS "lease_until?",
            (extract(epoch FROM next_attempt_at) * 1000)::bigint AS "next_attempt_at!",
            (extract(epoch FROM resolved_until) * 1000)::bigint AS "resolved_until?",
            last_failure
        FROM analytics.alert_notification_delivery
        "#
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let [state] = rows
        .try_into()
        .expect("one delivery position for this incident");
    state
}

async fn db_now(pool: &PgPool) -> i64 {
    sqlx::query_scalar!(
        r#"SELECT (extract(epoch FROM clock_timestamp()) * 1000)::bigint AS "now!""#
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn publish_firing(pool: &PgPool) -> i64 {
    let _app = setup(pool).await;
    rule(pool, "high", "50", 0).await;
    let start = sqlx::query_scalar!(
        "SELECT recorded_at_ms FROM analytics.alert_rule_activation_changes WHERE generation = 1",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    append_evidence(pool, "firing", start, Some("51")).await;
    assert!(
        PostgresAlertLifecycle::new(pool.clone())
            .advance_one()
            .await
            .unwrap()
    );
    start
}

struct Submission {
    payload: Value,
    respond: oneshot::Sender<Body>,
}

struct AlertmanagerFixture {
    client: Arc<AlertmanagerClient>,
    requests: mpsc::Receiver<Submission>,
    server: JoinHandle<()>,
}

impl AlertmanagerFixture {
    async fn start() -> Self {
        let (submissions, requests) = mpsc::channel(1);
        let app = Router::new().route(
            "/api/v2/alerts",
            post(move |body: Bytes| {
                let submissions = submissions.clone();
                async move {
                    let (respond, response) = oneshot::channel();
                    submissions
                        .send(Submission {
                            payload: serde_json::from_slice(&body).unwrap(),
                            respond,
                        })
                        .await
                        .unwrap();
                    // This response is HTTP submission evidence. The installed-product
                    // qualification observes downstream receiver delivery.
                    response.await.unwrap()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = AlertmanagerConfig::new(&format!(
            "http://{}/api/v2/alerts",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            client: Arc::new(AlertmanagerClient::new(config).unwrap()),
            requests,
            server,
        }
    }

    async fn begin_submission(&mut self, pool: &PgPool) -> (Submission, JoinHandle<()>) {
        let mut turn = tokio::spawn(run_fixture_turn(pool.clone(), self.client.clone()));
        let submission = tokio::select! {
            result = &mut turn => {
                result.unwrap();
                panic!("worker finished without submitting to the fixture");
            }
            submission = self.requests.recv() => {
                submission.expect("Alertmanager fixture stopped accepting submissions")
            }
        };
        (submission, turn)
    }

    async fn assert_idle_turn(&mut self, pool: &PgPool) {
        run_fixture_turn(pool.clone(), self.client.clone()).await;
        assert!(matches!(
            self.requests.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }
}

impl Drop for AlertmanagerFixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn run_fixture_turn(pool: PgPool, client: Arc<AlertmanagerClient>) {
    let work = PostgresAlertDelivery::new(pool);
    timeout(Duration::from_secs(8), run_turn(&work, &client))
        .await
        .expect("notification worker turn timed out")
        .expect("notification worker turn failed");
}

async fn make_retry_due(pool: &PgPool) {
    sqlx::query!(
        r"
        UPDATE
            analytics.alert_notification_delivery
        SET next_attempt_at = clock_timestamp() - interval '1 second'
        "
    )
    .execute(pool)
    .await
    .unwrap();
}

fn event_ms(payload: &Value, field: &str) -> i64 {
    let time = OffsetDateTime::parse(payload[field].as_str().unwrap(), &Rfc3339).unwrap();
    i64::try_from(time.unix_timestamp_nanos() / 1_000_000).unwrap()
}

fn assert_firing_identity(payload: &Value, start: i64) {
    assert_eq!(
        payload["labels"],
        json!({
            "alertname": "FleetIQNumericThreshold",
            "fleetiq_tenant": "tenant-a",
            "fleetiq_rule": "high",
            "fleetiq_revision": "1",
            "fleetiq_episode": "1",
            "fleetiq_scope": "asset-a",
            "fleetiq_target": "result",
        })
    );
    assert_eq!(event_ms(payload, "startsAt"), start + 1000);
    assert_eq!(payload["annotations"]["fleetiq_transition"], "1");
    assert_eq!(payload["annotations"]["fleetiq_phase"], "firing");
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn interrupted_notification_submission_retains_backoff_and_retries_same_identity(
    pool: PgPool,
) {
    let start = publish_firing(&pool).await;
    let mut alertmanager = AlertmanagerFixture::start().await;
    let (first, turn) = alertmanager.begin_submission(&pool).await;
    let in_flight = state(&pool).await;
    assert_eq!(in_flight.generation, 1);
    assert_eq!(in_flight.firing_version, 1);
    assert_eq!(in_flight.target_version, 1);
    assert_eq!(in_flight.accepted_version, 0);
    assert_eq!(in_flight.attempts, 1);
    assert!(in_flight.lease_until.is_some());
    assert_eq!(in_flight.last_failure, None);
    assert_eq!(in_flight.resolved_until, None);
    assert_firing_identity(&first.payload[0], start);

    // The fixture received the POST. Fail its response so the worker cannot
    // determine whether Alertmanager accepted the submission.
    let before_failure = db_now(&pool).await;
    let interrupted = Err::<Bytes, _>(std::io::Error::other("synthetic interrupted response"));
    first
        .respond
        .send(Body::from_stream(futures_util::stream::iter([interrupted])))
        .unwrap();
    turn.await.unwrap();
    let deferred = state(&pool).await;
    assert!(
        (before_failure + 2000..=db_now(&pool).await + 2000).contains(&deferred.next_attempt_at),
        "first failure must schedule a two-second retry: {deferred:?}"
    );
    assert_eq!(
        deferred,
        DeliveryState {
            lease_until: None,
            next_attempt_at: deferred.next_attempt_at,
            last_failure: Some("transport".into()),
            ..in_flight
        }
    );

    make_retry_due(&pool).await;
    let (retry, turn) = alertmanager.begin_submission(&pool).await;
    assert_firing_identity(&retry.payload[0], start);
    let retrying = state(&pool).await;
    assert_eq!(retrying.generation, 2);
    assert_eq!(retrying.attempts, 2);
    assert_eq!(retrying.accepted_version, 0);
    assert_eq!(retrying.last_failure.as_deref(), Some("transport"));
    assert!(retrying.lease_until.is_some());
    retry.respond.send(Body::empty()).unwrap();
    turn.await.unwrap();
    let accepted = state(&pool).await;
    assert_eq!(
        accepted,
        DeliveryState {
            accepted_version: 1,
            attempts: 0,
            lease_until: None,
            next_attempt_at: accepted.next_attempt_at,
            last_failure: None,
            ..retrying
        }
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn resolved_notification_reconciliation_fences_stale_generation_and_keeps_identity(
    pool: PgPool,
) {
    let start = publish_firing(&pool).await;
    let mut alertmanager = AlertmanagerFixture::start().await;
    let (firing, firing_turn) = alertmanager.begin_submission(&pool).await;
    assert_firing_identity(&firing.payload[0], start);
    firing.respond.send(Body::empty()).unwrap();
    firing_turn.await.unwrap();
    let firing_accepted = state(&pool).await;
    assert_eq!(firing_accepted.accepted_version, 1);
    assert_eq!(firing_accepted.resolved_until, None);

    append_evidence(&pool, "resolved", start + 1000, Some("49")).await;
    assert!(
        PostgresAlertLifecycle::new(pool.clone())
            .advance_one()
            .await
            .unwrap()
    );
    let (stale, stale_turn) = alertmanager.begin_submission(&pool).await;
    let resolving = state(&pool).await;
    assert_eq!(resolving.generation, 2);
    assert_eq!(resolving.firing_version, 1);
    assert_eq!(resolving.target_version, 2);
    assert_eq!(resolving.accepted_version, 1);
    assert_eq!(resolving.attempts, 1);
    assert!(resolving.lease_until.is_some());
    assert_eq!(resolving.resolved_until, None);
    assert_eq!(stale.payload[0]["labels"], firing.payload[0]["labels"]);
    assert_eq!(stale.payload[0]["startsAt"], firing.payload[0]["startsAt"]);
    assert_eq!(event_ms(&stale.payload[0], "endsAt"), start + 2000);
    assert_eq!(stale.payload[0]["annotations"]["fleetiq_transition"], "2");
    assert_eq!(stale.payload[0]["annotations"]["fleetiq_phase"], "resolved");

    // Expire the first lease while its HTTP reply is held. A replacement must
    // own the same target before the first success can reach the worker.
    sqlx::query!(
        r"
        UPDATE
            analytics.alert_notification_delivery
        SET lease_until = clock_timestamp() - interval '1 second',
            next_attempt_at = clock_timestamp() - interval '1 second'
        "
    )
    .execute(&pool)
    .await
    .unwrap();
    let (replacement, replacement_turn) = alertmanager.begin_submission(&pool).await;
    let current = state(&pool).await;
    assert_eq!(
        current,
        DeliveryState {
            generation: 3,
            attempts: 2,
            lease_until: current.lease_until,
            next_attempt_at: current.next_attempt_at,
            ..resolving
        }
    );
    assert!(current.lease_until.unwrap() > db_now(&pool).await);
    assert_eq!(replacement.payload, stale.payload);

    stale.respond.send(Body::empty()).unwrap();
    stale_turn.await.unwrap();
    assert_eq!(
        state(&pool).await,
        current,
        "stale success changed the replacement's durable state"
    );

    let before_acceptance = db_now(&pool).await;
    replacement.respond.send(Body::empty()).unwrap();
    replacement_turn.await.unwrap();
    let resolved = state(&pool).await;
    let after_acceptance = db_now(&pool).await;
    let horizon = resolved.resolved_until.unwrap();
    assert!((before_acceptance + 180_000..=after_acceptance + 180_000).contains(&horizon));
    assert_reconciliation_scheduled(&resolved, before_acceptance, after_acceptance);
    assert_eq!(
        resolved,
        DeliveryState {
            accepted_version: 2,
            attempts: 0,
            lease_until: None,
            next_attempt_at: resolved.next_attempt_at,
            resolved_until: Some(horizon),
            ..current
        }
    );

    reconcile_within_fixed_window(&pool, &mut alertmanager, &stale.payload, resolved).await;
}

fn assert_reconciliation_scheduled(state: &DeliveryState, before: i64, after: i64) {
    assert!(
        (before + 30_000..=after + 30_000).contains(&state.next_attempt_at),
        "resolution acceptance must schedule reconciliation in 30 seconds: {state:?}"
    );
    assert!(state.next_attempt_at < state.resolved_until.unwrap());
}

async fn reconcile_within_fixed_window(
    pool: &PgPool,
    alertmanager: &mut AlertmanagerFixture,
    payload: &Value,
    resolved: DeliveryState,
) {
    // Shorten the verified deadline so resetting it would differ even if the
    // next acceptance lands in the same clock tick. Keep reconciliation pending.
    sqlx::query!(
        r"
        UPDATE
            analytics.alert_notification_delivery
        SET resolved_until = resolved_until - interval '1 minute',
            next_attempt_at = resolved_until - interval '2 minutes'
        "
    )
    .execute(pool)
    .await
    .unwrap();
    let pending = state(pool).await;
    let horizon = pending.resolved_until.unwrap();
    assert_eq!(horizon, resolved.resolved_until.unwrap() - 60_000);
    assert!(db_now(pool).await < pending.next_attempt_at);
    assert!(pending.next_attempt_at < horizon);
    alertmanager.assert_idle_turn(pool).await;
    assert_eq!(state(pool).await, pending);

    make_retry_due(pool).await;
    let (reconciliation, reconciliation_turn) = alertmanager.begin_submission(pool).await;
    let healing = state(pool).await;
    assert_eq!(
        healing,
        DeliveryState {
            generation: 4,
            attempts: 1,
            lease_until: healing.lease_until,
            next_attempt_at: healing.next_attempt_at,
            ..pending
        }
    );
    assert!(healing.lease_until.is_some());
    assert_eq!(&reconciliation.payload, payload);
    let before_acceptance = db_now(pool).await;
    reconciliation.respond.send(Body::empty()).unwrap();
    reconciliation_turn.await.unwrap();
    let reconciled = state(pool).await;
    assert_eq!(
        reconciled.resolved_until,
        Some(horizon),
        "reconciliation changed the persisted resolution deadline"
    );
    assert_reconciliation_scheduled(&reconciled, before_acceptance, db_now(pool).await);
    assert_eq!(
        reconciled,
        DeliveryState {
            attempts: 0,
            lease_until: None,
            next_attempt_at: reconciled.next_attempt_at,
            ..healing
        }
    );

    sqlx::query!(
        r"
        UPDATE
            analytics.alert_notification_delivery
        SET resolved_until = clock_timestamp() - interval '1 second',
            next_attempt_at = clock_timestamp() - interval '1 second'
        "
    )
    .execute(pool)
    .await
    .unwrap();
    let expired = state(pool).await;
    alertmanager.assert_idle_turn(pool).await;
    assert_eq!(state(pool).await, expired);
}
mod schedules;
