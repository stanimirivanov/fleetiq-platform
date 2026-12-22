//! MQTT v1 first-receipt traces at the PostgreSQL acceptance and worker boundaries.

use fleetiq_domain::ExternalIdentifierAuthority;
use fleetiq_ingestion::{
    MqttBinding, ProtocolChannelId, ProtocolRouteCommand, ProtocolRouteSelection,
    ProtocolRouteWrite, ProtocolRoutingRepository, RegisteredIdentityChannel,
};
use fleetiq_postgres::PostgresProtocolRoutingRepository;
use fleetiq_protocol_sdk::{DeviceIdentityClaim, replay_wire::replay_fingerprint};

use super::*;

pub(super) async fn binding(pool: &PgPool) -> MqttBinding {
    let work = seed(pool).await;
    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO metadata.asset_external_identifiers (
            tenant_id,
            asset_id,
            identifier_kind,
            authority,
            identifier_value)
        VALUES (
            'tenant-a',
            'device-a',
            'gateway',
            'lab',
            'gw01');
        " })
    .execute(pool)
    .await
    .unwrap();
    let authority = ExternalIdentifierAuthority::new("lab").unwrap();
    let channel = RegisteredIdentityChannel {
        tenant_id: work.message.tenant_id().clone(),
        channel_id: ProtocolChannelId::new("lab-a").unwrap(),
        authority: Some(authority.clone()),
        selection: ProtocolRouteSelection {
            package: work.message.protocol_package().clone(),
            world: work.context.world,
        },
    };
    let routes = PostgresProtocolRoutingRepository::new(pool.clone());
    let command = ProtocolRouteCommand {
        tenant_id: channel.tenant_id.clone(),
        device_asset_id: work.message.device_asset_id().clone(),
        channel_id: channel.channel_id.clone(),
        expected_revision: 0,
        selection: Some(channel.selection.clone()),
        actor_id: ActorId::new("operator-a").unwrap(),
        recorded_at: UnixTimeMillis::new(100),
    };
    assert!(matches!(
        routes.change(&command).await.unwrap(),
        ProtocolRouteWrite::Committed(_)
    ));
    let claim = DeviceIdentityClaim::new("gateway".into(), "gw01".into()).unwrap();
    MqttBinding {
        route: routes.resolve(&channel, &claim).await.unwrap().unwrap(),
        broker: "broker-a".into(),
        principal: "publisher-a".into(),
        client_id: "gateway-a".into(),
        uplink: "fiq/v1/t/ta/c/ca/d/da/g/g1/up".into(),
        authority,
        identifier: "gw01".into(),
    }
}

// V1 examples A and C, with independently derived IDs for the replay fixture's device-a.
pub(super) const A: &[u8] =
    b"\x01\x00\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\x0b\x0c\x0d\x0e\x0f\x04gw01\xff\xff\xff\xf9";
pub(super) const ID_A: &str =
    "mqtt.v1.971dde68cb52e141afbc1a4b07d3c27aa726cd60561cdb47c099ef8c4fc09d17";

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn lost_response_and_restart_recover_the_first_receipt(pool: PgPool) {
    let binding = binding(&pool).await;
    let connect = || {
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with((*pool.connect_options()).clone())
    };
    let original = connect().await.unwrap();
    let first_pid = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
        .fetch_one(&original)
        .await
        .unwrap();
    // Discard the successful response. Only the producer frame and mapping survive.
    PostgresReplayRepository::new(original.clone())
        .accept_mqtt(&binding, A, UnixTimeMillis::new(1000))
        .await
        .unwrap()
        .unwrap();
    original.close().await;
    assert_eq!(Counts::read(&pool).await, Counts::expected(1, 0));
    let restarted = connect().await.unwrap();
    let second_pid = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
        .fetch_one(&restarted)
        .await
        .unwrap();
    assert_ne!(first_pid, second_pid);
    let repo = PostgresReplayRepository::new(restarted.clone());
    let recovered = repo
        .accept_mqtt(&binding, A, UnixTimeMillis::new(2000))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered.id().as_str(), ID_A);
    assert_eq!(recovered.received_at(), UnixTimeMillis::new(1000));
    assert_eq!(recovered.execution(), &replay_fingerprint());
    complete_once(&restarted, &binding, A, ID_A, 1000).await;
    assert_eq!(Counts::read(&pool).await, Counts::expected(1, 1));
    restarted.close().await;
}

const B: &[u8] =
    b"\x01\x00\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\x0b\x0c\x0d\x0e\x0f\x04gw01\x00\x00\x00\x08";
const C: &[u8] =
    b"\x01\x00\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\x0b\x0c\x0d\x0e\x10\x04gw01\xff\xff\xff\xf9";
const ID_C: &str = "mqtt.v1.40e42d798896643b64e385be65eca0d0dd9891ee5b8a44c5923b185847b510e6";

// Observe independently so an orphan in any table cannot hide behind an inner join.
#[derive(Debug, PartialEq, Eq)]
struct Counts {
    facts: i64,
    sessions: i64,
    work: i64,
    origins: i64,
    markers: i64,
    observations: i64,
}

fn fixture(source: &str) -> [Value; 5] {
    let model: Value = serde_json::from_str(source).unwrap();
    let states = model["states"].as_array().unwrap();
    assert_eq!(states.len(), 5);
    std::array::from_fn(|i| states[i]["state"].clone())
}

impl Counts {
    fn state(&self, phase: &str, frame: &str, reply: &str) -> Value {
        // Project to Quint only after proving that each set is complete.
        assert_eq!(self, &Self::expected(self.facts, self.observations));
        json!({
            "phase": phase,
            "frame": frame,
            "reply": reply,
            "events": {"#bigint": self.facts.to_string()},
            "effects": {"#bigint": self.observations.to_string()},
        })
    }

    fn expected(events: i64, completed: i64) -> Self {
        Self {
            facts: events,
            sessions: events,
            work: events,
            origins: events,
            markers: completed,
            observations: completed,
        }
    }

    async fn read(pool: &PgPool) -> Self {
        sqlx::query_as!(
            Self,
            r#"
            SELECT (
                    SELECT count(*)
                    FROM ingestion.accepted_messages) AS "facts!",
                (
                    SELECT count(*)
                    FROM ingestion.replay_sessions) AS "sessions!",
                (
                    SELECT count(*)
                    FROM ingestion.replay_work) AS "work!",
                (
                    SELECT count(*)
                    FROM ingestion.mqtt_origins) AS "origins!",
                (
                    SELECT count(*)
                    FROM ingestion.decoded_message_results) AS "markers!",
                (
                    SELECT count(*)
                    FROM ingestion.decoded_observations) AS "observations!"
            "#
        )
        .fetch_one(pool)
        .await
        .unwrap()
    }
}

async fn complete_once(pool: &PgPool, binding: &MqttBinding, frame: &[u8], id: &str, first: i64) {
    let worker = PostgresReplayRepository::new(pool.clone());
    let lease = worker.claim().await.unwrap().unwrap();
    let message = lease.work.message();
    assert_eq!(message.id().as_str(), id);
    assert_eq!(message.received_at().get(), first);
    assert_eq!(message.payload().as_bytes(), frame);
    assert_eq!(message.protocol_package(), binding.route.release.package());
    assert_eq!(
        lease.work.context(),
        &ReplayContext {
            session: id.into(),
            sequence: 1,
            pre_state: vec![],
            digest: binding.route.release.artifact_digest(),
            world: ProtocolAdmissionWorld::Identity,
            execution: replay_fingerprint(),
        }
    );
    let effects = ReplayEffects {
        outputs: vec![DecodedOutput::new(
            DeviceEndpointId::new("gateway").unwrap(),
            SourceSignalId::new("count").unwrap(),
            DecodedMeasurement::new(DecodedValue::Integer(-7), None, ObservationQuality::Good)
                .unwrap(),
            None,
        )],
        state: vec![],
    };
    let (batch, state) = effects.batch(&lease.work).unwrap();
    assert!(worker.complete(&lease, &batch, &state).await.unwrap());
    let snapshot = replay_snapshot(pool, &lease.work).await.unwrap();
    assert_eq!(snapshot.checkpoint_sequence, 1);
    assert_eq!(snapshot.completion_generation, 1);
    assert_eq!(snapshot.observations[0]["value_integer"], -7);
    assert_eq!(snapshot.observations.as_array().unwrap().len(), 1);
    assert!(worker.claim().await.unwrap().is_none());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn distinct_keys_with_identical_measurements_complete_once_each(pool: PgPool) {
    let binding = binding(&pool).await;
    let [initial, first_a, retry_a, first_c, retry_c] =
        fixture(include_str!("fixtures/mqtt_distinct.itf.json"));
    assert_eq!(
        Counts::read(&pool).await.state("initial", "C", "pending"),
        initial
    );
    for (accepted, repeated) in [(first_a, retry_a), (first_c, retry_c)] {
        let name = accepted["frame"].as_str().unwrap();
        let (frame, id, first, events) = match name {
            "A" => (A, ID_A, 1000, 1),
            "C" => (C, ID_C, 3000, 2),
            _ => panic!("unexpected MQTT event"),
        };
        let repo = PostgresReplayRepository::new(pool.clone());
        let receipt = repo
            .accept_mqtt(&binding, frame, UnixTimeMillis::new(first))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(receipt.id().as_str(), id);
        assert_eq!(receipt.received_at().get(), first);
        assert_eq!(receipt.execution(), &replay_fingerprint());
        let pending = Counts::read(&pool).await;
        assert_eq!(pending, Counts::expected(events, events - 1));
        assert_eq!(
            pending.state("accepted", name, &receipt.received_at().get().to_string()),
            accepted
        );
        complete_once(&pool, &binding, frame, id, first).await;
        let restarted = PostgresReplayRepository::new(pool.clone());
        let retry = restarted
            .accept_mqtt(&binding, frame, UnixTimeMillis::new(first + 1500))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(retry.id(), receipt.id());
        assert_eq!(retry.received_at(), receipt.received_at());
        assert_eq!(retry.execution(), receipt.execution());
        assert!(restarted.claim().await.unwrap().is_none());
        let completed = Counts::read(&pool).await;
        assert_eq!(completed, Counts::expected(events, events));
        assert_eq!(
            completed.state("redelivered", name, &retry.received_at().get().to_string()),
            repeated
        );
    }
}

async fn blocked_backend(pool: &PgPool, blocker: i32, lock_type: &str) -> i32 {
    loop {
        let waiting_pid = sqlx::query_scalar!(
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
        .await
        .unwrap();
        if let Some(pid) = waiting_pid {
            return pid;
        }
        tokio::task::yield_now().await;
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Trace {
    parked: Counts,
    contested: Counts,
    retry_time: Option<i64>,
    committed: Counts,
    completed: Counts,
}

impl Trace {
    fn expected(retry_time: Option<i64>) -> Self {
        Self {
            parked: Counts::expected(0, 0),
            contested: Counts::expected(0, 0),
            retry_time,
            committed: Counts::expected(1, 0),
            completed: Counts::expected(1, 1),
        }
    }
}

async fn contested_trace(pool: &PgPool, source: &str) -> Trace {
    let binding = binding(pool).await;
    let states = fixture(source);
    let name = states[0]["frame"].as_str().unwrap();
    let retry = match name {
        "A" => A,
        "B" => B,
        _ => panic!("unexpected MQTT contender"),
    };
    let initial = Counts::read(pool).await;
    // Both clients use the real adapter. The test-local trigger parks the winner
    // after its origin insert, while the session's unique key remains uncommitted.
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.park_origin ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            PERFORM pg_advisory_xact_lock(728);
            RETURN NEW;
        END
        $$;

        CREATE TRIGGER park_origin
            AFTER INSERT ON ingestion.mqtt_origins
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.park_origin ();
        " })
    .execute(pool)
    .await
    .unwrap();
    let mut controller = pool.begin().await.unwrap();
    sqlx::query!("SELECT pg_advisory_xact_lock(728)")
        .execute(&mut *controller)
        .await
        .unwrap();
    let pid = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
        .fetch_one(&mut *controller)
        .await
        .unwrap();
    let (release, start) = tokio::sync::oneshot::channel();
    let observe = async {
        let winner = blocked_backend(pool, pid, "advisory").await;
        let parked = Counts::read(pool).await;
        release.send(()).unwrap();
        blocked_backend(pool, winner, "transactionid").await;
        let contested = Counts::read(pool).await;
        controller.commit().await.unwrap();
        (parked, contested)
    };
    let repo = PostgresReplayRepository::new(pool.clone());
    let first = repo.accept_mqtt(&binding, A, UnixTimeMillis::new(1000));
    let second = async {
        start.await.unwrap();
        repo.accept_mqtt(&binding, retry, UnixTimeMillis::new(2000))
            .await
    };
    let ((parked, contested), first, second) =
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            tokio::join!(observe, first, second)
        })
        .await
        .expect("MQTT first-receipt contention timed out");
    let winner = first.unwrap().unwrap();
    assert_eq!(winner.id().as_str(), ID_A);
    assert_eq!(winner.received_at().get(), 1000);
    assert_eq!(winner.execution(), &replay_fingerprint());
    let retry_time = second.unwrap().map(|receipt| {
        assert_eq!(receipt.id(), winner.id());
        assert_eq!(receipt.execution(), winner.execution());
        receipt.received_at().get()
    });
    let committed = Counts::read(pool).await;
    complete_once(pool, &binding, A, ID_A, 1000).await;
    let completed = Counts::read(pool).await;
    let reply = retry_time.map_or_else(|| "conflict".to_owned(), |time| time.to_string());
    assert_eq!(
        [
            initial.state("initial", name, "pending"),
            parked.state("first_parked", name, "pending"),
            contested.state("retry_waiting", name, "pending"),
            committed.state("resolved", name, &reply),
            completed.state("completed", name, &reply),
        ],
        states
    );
    Trace {
        parked,
        contested,
        retry_time,
        committed,
        completed,
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn exact_first_receipt_trace(pool: PgPool) {
    let mut observed = contested_trace(&pool, include_str!("fixtures/mqtt_exact.itf.json")).await;
    let expected = Trace::expected(Some(1000));
    assert_eq!(observed, expected);
    // Negative controls perturb a passing trace, independently of the adapter.
    observed.retry_time = Some(2000);
    assert_ne!(observed, expected);
    observed.retry_time = Some(1000);
    observed.completed.observations += 1;
    assert_ne!(observed, expected);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn conflicting_first_receipt_trace(pool: PgPool) {
    let mut observed =
        contested_trace(&pool, include_str!("fixtures/mqtt_conflict.itf.json")).await;
    let expected = Trace::expected(None);
    assert_eq!(observed, expected);
    observed.retry_time = Some(1000);
    assert_ne!(observed, expected);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn failed_commit_leaves_no_partial_receipt_and_retry_establishes_its_time(pool: PgPool) {
    let binding = binding(&pool).await;
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.abort_origin ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            RAISE EXCEPTION 'injected commit failure';
        END
        $$;

        CREATE CONSTRAINT TRIGGER abort_origin
            AFTER INSERT ON ingestion.mqtt_origins DEFERRABLE INITIALLY DEFERRED
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.abort_origin ();
        " })
    .execute(&pool)
    .await
    .unwrap();
    let repo = PostgresReplayRepository::new(pool.clone());
    assert!(
        repo.accept_mqtt(&binding, A, UnixTimeMillis::new(1000))
            .await
            .is_err()
    );
    assert_eq!(Counts::read(&pool).await, Counts::expected(0, 0));
    sqlx::raw_sql(indoc::indoc! { r"
        DROP TRIGGER abort_origin ON ingestion.mqtt_origins;
        " })
    .execute(&pool)
    .await
    .unwrap();
    let retry = PostgresReplayRepository::new(pool.clone())
        .accept_mqtt(&binding, A, UnixTimeMillis::new(2000))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retry.received_at().get(), 2000);
    complete_once(&pool, &binding, A, ID_A, 2000).await;
    assert_eq!(Counts::read(&pool).await, Counts::expected(1, 1));
}
