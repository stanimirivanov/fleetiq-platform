//! Durable replay tests use real locks/transactions and explicit expiry, not sleeps.
#![cfg(test)]

use fleetiq_domain::{
    ActorId, AssetId, DeviceEndpointId, SourceSignalId, TenantId, UnixTimeMillis,
};
use fleetiq_ingestion::{
    PROTOCOL_ADMISSION_POLICY, PendingAcceptedMessage, PendingReplayWork, ProtocolAdmission,
    ProtocolAdmissionWorld, ProtocolArtifact, ProtocolArtifactStore, ProtocolPackageCatalog,
    ProtocolPackageRelease, ReplayContext, ReplayEffects, ReplayLease, ReplayRepository,
    ReplayWork,
};
use fleetiq_postgres::{
    PostgresProtocolArtifactStore, PostgresProtocolPackageCatalog, PostgresReplayRepository,
};
use fleetiq_protocol_sdk::DecodedOutput;
use fleetiq_telemetry::{
    AcceptedMessage, AcceptedMessageId, AcceptedPayload, DecodedMeasurement, DecodedValue,
    ObservationQuality, ProtocolPackageId, ProtocolPackageRef, ProtocolPackageVersion,
};
use serde_json::{Value, json};
use sqlx::{PgExecutor, PgPool};

async fn seed(pool: &PgPool) -> PendingReplayWork {
    seed_replay(pool, &["tenant-a", "tenant-b"]).await
}

async fn seed_replay(pool: &PgPool, tenants: &[&str]) -> PendingReplayWork {
    for statement in [
        indoc::indoc! { r"
            INSERT INTO metadata.tenants (
                tenant_id)
            SELECT tenant_id
            FROM unnest($1::text[]) AS tenant (tenant_id)
            " },
        indoc::indoc! { r"
            INSERT INTO metadata.asset_type_definitions (
                tenant_id,
                type_id,
                version,
                display_name,
                property_count)
            SELECT tenant_id,
                'equipment',
                1,
                'Equipment',
                0
            FROM unnest($1::text[]) AS tenant (tenant_id)
            " },
        indoc::indoc! { r"
            INSERT INTO metadata.assets (
                tenant_id,
                asset_id,
                type_id,
                type_version,
                display_name)
            SELECT tenant_id,
                'device-a',
                'equipment',
                1,
                'Device'
            FROM unnest($1::text[]) AS tenant (tenant_id)
            " },
        indoc::indoc! { r"
            INSERT INTO metadata.communication_devices (
                tenant_id,
                device_asset_id)
            SELECT tenant_id,
                'device-a'
            FROM unnest($1::text[]) AS tenant (tenant_id)
            " },
    ] {
        sqlx::query(statement)
            .bind(tenants)
            .execute(pool)
            .await
            .unwrap();
    }
    sqlx::query!("INSERT INTO identity.actors ( actor_id) VALUES ( 'operator-a')")
        .execute(pool)
        .await
        .unwrap();
    let artifact = ProtocolArtifact::new(b"replay-fixture-component".to_vec()).unwrap();
    let package = ProtocolPackageRef::new(
        ProtocolPackageId::new("fixture.custom").unwrap(),
        ProtocolPackageVersion::new("1").unwrap(),
    );
    let release = ProtocolPackageRelease::new(
        TenantId::new("tenant-a").unwrap(),
        package.clone(),
        artifact.digest(),
        artifact.size_bytes(),
    );
    let catalog = PostgresProtocolPackageCatalog::new(pool.clone());
    catalog.register(&release).await.unwrap();
    let store = PostgresProtocolArtifactStore::new(pool.clone());
    store.put(&release, &artifact).await.unwrap();
    store
        .record(&ProtocolAdmission {
            release,
            world: ProtocolAdmissionWorld::Identity,
            policy_version: PROTOCOL_ADMISSION_POLICY,
            actor_id: ActorId::new("operator-a").unwrap(),
            admitted_at: UnixTimeMillis::new(1),
        })
        .await
        .unwrap();
    PendingReplayWork {
        message: PendingAcceptedMessage::new(
            AcceptedMessageId::new("message-1").unwrap(),
            TenantId::new("tenant-a").unwrap(),
            AssetId::new("device-a").unwrap(),
            package,
            UnixTimeMillis::new(100),
            AcceptedPayload::new(b"handshake".as_slice()),
        ),
        context: ReplayContext {
            session: "session-1".into(),
            sequence: 1,
            digest: artifact.digest(),
            world: ProtocolAdmissionWorld::Identity,
            execution: fleetiq_protocol_sdk::replay_wire::replay_fingerprint(),
            pre_state: vec![],
        },
    }
}
fn next(work: &PendingReplayWork, state: Vec<u8>) -> PendingReplayWork {
    let m = &work.message;
    PendingReplayWork {
        message: PendingAcceptedMessage::new(
            AcceptedMessageId::new(format!("message-{}", work.context.sequence + 1)).unwrap(),
            m.tenant_id().clone(),
            m.device_asset_id().clone(),
            m.protocol_package().clone(),
            m.received_at(),
            AcceptedPayload::new(b"sample".as_slice()),
        ),
        context: ReplayContext {
            sequence: work.context.sequence + 1,
            pre_state: state,
            ..work.context.clone()
        },
    }
}
async fn expire(pool: &PgPool, lease: &ReplayLease) {
    sqlx::query!("UPDATE ingestion.replay_work SET lease_until_ms = 0 WHERE tenant_id = $1 AND message_id = $2", lease.work.message().tenant_id().as_str(), lease.work.message().id().as_str())
    .execute(pool)
    .await
    .unwrap();
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn durable_input_retry_and_restart_preserve_exact_context(pool: PgPool) {
    let work = seed(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    let accepted = repo.enqueue(&work).await.unwrap().unwrap();
    assert!(work.matches(&accepted));
    assert_eq!(repo.enqueue(&work).await.unwrap(), Some(accepted.clone()));
    let mut collision = work.clone();
    collision.context.pre_state = vec![9];
    assert!(repo.enqueue(&collision).await.is_err());
    collision = work.clone();
    collision.context.session = "another-session".into();
    assert!(repo.enqueue(&collision).await.unwrap().is_none());
    assert!(repo.enqueue(&next(&work, vec![1])).await.unwrap().is_none());
    let lease = PostgresReplayRepository::new(pool.clone())
        .claim()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lease.work, accepted);
    assert!(repo.claim().await.unwrap().is_none());
    expire(&pool, &lease).await;
    let recovered = repo.claim().await.unwrap().unwrap();
    assert_eq!(recovered.work, lease.work);
    assert!(recovered.generation > lease.generation);
    let (batch, state) = ReplayEffects {
        outputs: vec![],
        state: vec![1],
    }
    .batch(&accepted)
    .unwrap();
    assert!(!repo.complete(&lease, &batch, &state).await.unwrap());
    assert!(repo.complete(&recovered, &batch, &state).await.unwrap());
    // Simulate a lost successful completion response: same receipt is safe even
    // after the lease deadline and after a later turn commits.
    assert!(repo.complete(&recovered, &batch, &state).await.unwrap());
    let second = next(&work, state);
    let second_accepted = repo.enqueue(&second).await.unwrap().unwrap();
    let second_lease = repo.claim().await.unwrap().unwrap();
    let (batch2, state2) = ReplayEffects {
        outputs: vec![],
        state: vec![2],
    }
    .batch(&second_accepted)
    .unwrap();
    assert!(
        repo.complete(&second_lease, &batch2, &state2)
            .await
            .unwrap()
    );
    assert_eq!(repo.enqueue(&work).await.unwrap(), Some(accepted));
    assert!(repo.complete(&recovered, &batch, &[1]).await.unwrap());
    assert!(!repo.complete(&recovered, &batch, &[3]).await.unwrap());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn stale_replay_completion_preserves_durable_result_before_reclaimed_worker_commits(
    pool: PgPool,
) {
    let work = seed(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    let accepted = repo.enqueue(&work).await.unwrap().unwrap();
    let worker_a = repo.claim().await.unwrap().unwrap();
    assert_eq!(worker_a.work, accepted);
    expire(&pool, &worker_a).await;
    let worker_b = repo.claim().await.unwrap().unwrap();
    assert_eq!(worker_b.work, accepted);
    assert!(worker_b.generation > worker_a.generation);

    let before = replay_snapshot(&pool, &accepted).await.unwrap();
    assert_eq!(before, pending_snapshot(worker_b.generation));

    let (batch, state) = completion_effects().batch(&accepted).unwrap();
    let stale_result = repo.complete(&worker_a, &batch, &state).await;
    assert!(!stale_result.unwrap());
    assert_eq!(
        replay_snapshot(&pool, &accepted).await.unwrap(),
        before,
        "stale completion changed the durable replay snapshot"
    );

    assert!(repo.complete(&worker_b, &batch, &state).await.unwrap());
    assert_eq!(
        replay_snapshot(&pool, &accepted).await.unwrap(),
        committed_snapshot(&accepted, worker_b.generation)
    );
}

#[derive(Debug, PartialEq, sqlx::FromRow)]
struct ReplaySnapshot {
    checkpoint_sequence: i64,
    checkpoint_state: Vec<u8>,
    decoded_marker: Option<Value>,
    observations: Value,
    completion_status: String,
    completion_generation: i64,
    completion_receipt: Option<Vec<u8>>,
}

fn completion_effects() -> ReplayEffects {
    ReplayEffects {
        outputs: [42, 7]
            .into_iter()
            .map(|value| {
                DecodedOutput::new(
                    DeviceEndpointId::new("main").unwrap(),
                    SourceSignalId::new("sample").unwrap(),
                    DecodedMeasurement::new(
                        DecodedValue::Integer(value),
                        None,
                        ObservationQuality::Good,
                    )
                    .unwrap(),
                    None,
                )
            })
            .collect(),
        state: vec![1],
    }
}

fn pending_snapshot(generation: i64) -> ReplaySnapshot {
    ReplaySnapshot {
        checkpoint_sequence: 0,
        checkpoint_state: vec![],
        decoded_marker: None,
        observations: json!([]),
        completion_status: "pending".to_owned(),
        completion_generation: generation,
        completion_receipt: None,
    }
}

fn committed_snapshot(work: &ReplayWork, generation: i64) -> ReplaySnapshot {
    let message = work.message();
    let package = message.protocol_package();
    let expected_observation = |index: i64, value: i64| {
        json!({
            "tenant_id": message.tenant_id().as_str(),
            "message_id": message.id().as_str(),
            "protocol_package_id": package.id().as_str(),
            "protocol_package_version": package.version().as_str(),
            "output_index": index,
            "decoded_revision": 1,
            "endpoint_id": "main",
            "signal_id": "sample",
            "device_recorded_at_ms": null,
            "acquisition_at_ms": null,
            "acquisition_basis": null,
            "value_kind": "integer",
            "value_boolean": null,
            "value_integer": value,
            "value_decimal": null,
            "value_text": null,
            "source_unit": null,
            "quality": "good",
        })
    };
    ReplaySnapshot {
        checkpoint_sequence: 1,
        checkpoint_state: vec![1],
        decoded_marker: Some(json!({
            "tenant_id": message.tenant_id().as_str(),
            "message_id": message.id().as_str(),
            "protocol_package_id": package.id().as_str(),
            "protocol_package_version": package.version().as_str(),
            "observation_count": 2,
            "decoded_revision": 1,
            "canrover_message_id": null,
            "correction_rev": null,
        })),
        observations: json!([expected_observation(0, 42), expected_observation(1, 7)]),
        completion_status: "completed".to_owned(),
        completion_generation: generation,
        completion_receipt: Some(vec![1]),
    }
}

async fn replay_snapshot<'e>(
    db: impl PgExecutor<'e>,
    work: &ReplayWork,
) -> sqlx::Result<ReplaySnapshot> {
    // Read all effects in one statement. Check observation rows independently
    // of the marker's count so a stray row is visible even if it is uncounted.
    sqlx::query_as(indoc::indoc! { r"
        SELECT s.current_sequence AS checkpoint_sequence,
            s.state AS checkpoint_state,
            to_jsonb (d) AS decoded_marker,
            COALESCE((
                SELECT jsonb_agg(to_jsonb (o)
                ORDER BY o.output_index)
                FROM ingestion.decoded_observations o
                WHERE o.tenant_id = w.tenant_id
                    AND o.message_id = w.message_id), '[]'::jsonb) AS observations,
            w.status AS completion_status,
            w.generation AS completion_generation,
            w.next_state AS completion_receipt
        FROM ingestion.replay_work w
            JOIN ingestion.replay_sessions s ON s.tenant_id = w.tenant_id
                AND s.session_id = w.session_id
            LEFT JOIN ingestion.decoded_message_results d ON d.tenant_id = w.tenant_id
                AND d.message_id = w.message_id
        WHERE w.tenant_id = $1
            AND w.message_id = $2
            AND w.session_id = $3
        " })
    .bind(work.message().tenant_id().as_str())
    .bind(work.message().id().as_str())
    .bind(&work.context().session)
    .fetch_one(db)
    .await
}

#[path = "replay/frame_validation.rs"]
mod frame_validation;
#[path = "replay/lock_first.rs"]
mod lock_first;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn competing_claims_have_one_winner_and_poison_blocks_successors(pool: PgPool) {
    let work = seed(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    assert!(repo.enqueue(&work).await.unwrap().is_some());
    let other = repo.clone();
    let (a, b) = tokio::join!(repo.claim(), other.claim());
    let claims = [a.unwrap(), b.unwrap()];
    assert_eq!(claims.iter().filter(|v| v.is_some()).count(), 1);
    let lease = claims.into_iter().flatten().next().unwrap();
    assert!(repo.poison(&lease).await.unwrap());
    assert!(repo.claim().await.unwrap().is_none());
    assert!(repo.enqueue(&next(&work, vec![])).await.unwrap().is_none());
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn abandoned_attempts_are_bounded_and_preserve_poison_evidence(pool: PgPool) {
    let work = seed(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    assert!(repo.enqueue(&work).await.unwrap().is_some());
    for generation in 1..=3 {
        let lease = repo.claim().await.unwrap().unwrap();
        assert_eq!(lease.generation, generation);
        expire(&pool, &lease).await;
    }
    assert!(repo.claim().await.unwrap().is_none());
    let status: String = sqlx::query_scalar!("SELECT status FROM ingestion.replay_work")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "poisoned");
    let lost = sqlx::query_scalar!(
        "SELECT count(*) AS \"lost!\" FROM ingestion.replay_attempts WHERE closed_at_ms IS NULL"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(lost, 3);
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn checkpoint_failure_rolls_back_all_outputs_and_allows_exact_recovery(pool: PgPool) {
    let work = seed(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    assert!(repo.enqueue(&work).await.unwrap().is_some());
    let lease = repo.claim().await.unwrap().unwrap();
    // Fault after inserting a nonempty result, before checkpoint commit: neither
    // the observation nor its completion marker may survive the failed commit.
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.fail_replay_fixture ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            RAISE EXCEPTION 'fixture checkpoint refusal';
        END
        $$;

        CREATE TRIGGER fixture_checkpoint_refusal
            BEFORE UPDATE ON ingestion.replay_sessions
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.fail_replay_fixture ();
        " })
    .execute(&pool)
    .await
    .unwrap();
    let output = fleetiq_protocol_sdk::DecodedOutput::new(
        fleetiq_domain::DeviceEndpointId::new("main").unwrap(),
        fleetiq_domain::SourceSignalId::new("sample").unwrap(),
        fleetiq_telemetry::DecodedMeasurement::new(
            fleetiq_telemetry::DecodedValue::Integer(42),
            None,
            fleetiq_telemetry::ObservationQuality::Good,
        )
        .unwrap(),
        None,
    );
    let (batch, state) = ReplayEffects {
        outputs: vec![output],
        state: vec![1],
    }
    .batch(&lease.work)
    .unwrap();
    assert!(repo.complete(&lease, &batch, &state).await.is_err());
    let settlement = sqlx::query_scalar!("SELECT closed_at_ms FROM ingestion.replay_attempts")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(settlement.is_none());
    let observations: i64 =
        sqlx::query_scalar!("SELECT count(*) AS \"count!\" FROM ingestion.decoded_observations")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(observations, 0);
    let count: i64 =
        sqlx::query_scalar!("SELECT count(*) AS \"count!\" FROM ingestion.decoded_message_results")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 0);
    sqlx::raw_sql(indoc::indoc! { r"
        DROP TRIGGER fixture_checkpoint_refusal ON ingestion.replay_sessions;
        " })
    .execute(&pool)
    .await
    .unwrap();
    assert!(repo.complete(&lease, &batch, &state).await.unwrap());
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn tenant_and_immutable_context_cannot_be_rebound(pool: PgPool) {
    let work = seed(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    assert!(repo.enqueue(&work).await.unwrap().is_some());
    assert!(
        sqlx::query!(
            "UPDATE ingestion.replay_work SET pre_state = $1",
            vec![1_u8]
        )
        .execute(&pool)
        .await
        .is_err()
    );
    assert!(
        sqlx::query!(
            "UPDATE ingestion.replay_sessions SET artifact_sha256 = $1",
            vec![0_u8; 32]
        )
        .execute(&pool)
        .await
        .is_err()
    );
    assert!(
        sqlx::query!(
            "UPDATE ingestion.replay_work SET status = 'completed', next_state = ''::bytea"
        )
        .execute(&pool)
        .await
        .is_err()
    );
    let m = &work.message;
    let mut foreign = work.clone();
    foreign.message = PendingAcceptedMessage::new(
        m.id().clone(),
        TenantId::new("tenant-b").unwrap(),
        m.device_asset_id().clone(),
        m.protocol_package().clone(),
        m.received_at(),
        m.payload().clone(),
    );
    assert!(repo.enqueue(&foreign).await.is_err());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn incompatible_execution_is_neither_claimed_nor_quarantined(pool: PgPool) {
    let work = seed(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    let mut incompatible = work.clone();
    incompatible.context.execution = [0; 32];
    assert!(repo.enqueue(&incompatible).await.is_err());
    // Model a session written by a prior immutable runtime, through normal INSERT
    // constraints. A new worker must leave both pending and exhausted work alone.
    sqlx::query!(
        r"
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
        VALUES (
            'tenant-a',
            'session-1',
            'device-a',
            'fixture.custom',
            '1',
            $1,
            'identity-v1',
            1,
            1,
            $2)
        ",
        work.context.digest.as_bytes().as_slice(),
        [0_u8; 32].as_slice()
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query!(
        r"
        INSERT INTO ingestion.accepted_messages (
            tenant_id,
            message_id,
            device_asset_id,
            protocol_package_id,
            protocol_package_version,
            received_at_ms,
            payload)
        VALUES (
            'tenant-a',
            'message-1',
            'device-a',
            'fixture.custom',
            '1',
            100,
            $1)
        ",
        work.message.payload().as_bytes()
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query!(
        r"
        INSERT INTO ingestion.replay_work (
            tenant_id,
            message_id,
            session_id,
            SEQUENCE,
            pre_state)
        VALUES ('tenant-a',
            'message-1',
            'session-1',
            1,
            ''::bytea)
        "
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(repo.claim().await.unwrap().is_none());
    sqlx::query!(
        "UPDATE ingestion.replay_work SET generation = 3, attempts = 3, lease_until_ms = 0"
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(repo.claim().await.unwrap().is_none());
    let status: String = sqlx::query_scalar!("SELECT status FROM ingestion.replay_work")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "pending");
    assert!(repo.enqueue(&work).await.unwrap().is_none());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn live_claim_is_message_scoped_and_competes_with_global_recovery(pool: PgPool) {
    use fleetiq_ingestion::LiveReplayRepository;
    let work = seed(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    let accepted = repo.enqueue(&work).await.unwrap().unwrap();
    let missing = AcceptedMessage::new(
        AcceptedMessageId::new("missing").unwrap(),
        work.message.tenant_id().clone(),
        work.message.device_asset_id().clone(),
        work.message.protocol_package().clone(),
        work.message.received_at(),
        work.message.payload().clone(),
    );
    assert!(repo.claim_exact(&missing).await.unwrap().is_none());
    let foreign = AcceptedMessage::new(
        work.message.id().clone(),
        TenantId::new("tenant-b").unwrap(),
        work.message.device_asset_id().clone(),
        work.message.protocol_package().clone(),
        work.message.received_at(),
        work.message.payload().clone(),
    );
    assert!(repo.claim_exact(&foreign).await.unwrap().is_none());
    let other = repo.clone();
    let (live, recovery) = tokio::join!(repo.claim_exact(accepted.message()), other.claim());
    let claims = [live.unwrap(), recovery.unwrap()];
    assert_eq!(claims.iter().flatten().count(), 1);
    assert_eq!(claims.into_iter().flatten().next().unwrap().work, accepted);
    assert!(
        repo.claim_exact(accepted.message())
            .await
            .unwrap()
            .is_none()
    );
}

#[path = "replay/diagnostics.rs"]
mod diagnostics;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn replay_work_is_visible_to_retention_protection(pool: PgPool) {
    let work = seed(&pool).await;
    let before = sqlx::query_file!("src/history/retention/context.sql", "tenant-a")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!before.replay);
    assert!(
        before.semantic,
        "unfinished global discovery is protected even before queueing"
    );
    let semantics = fleetiq_postgres::PostgresSemanticWorkRepository::new(pool.clone());
    fleetiq_history::SemanticWorkRepository::seed(&semantics)
        .await
        .unwrap();
    let discovered = sqlx::query_file!("src/history/retention/context.sql", "tenant-a")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!discovered.semantic);

    let repo = PostgresReplayRepository::new(pool.clone());
    assert!(repo.enqueue(&work).await.unwrap().is_some());
    let pending = sqlx::query_file!("src/history/retention/context.sql", "tenant-a")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(pending.replay);
    let lease = repo.claim().await.unwrap().unwrap();
    let (batch, state) = ReplayEffects {
        outputs: vec![],
        state: vec![1],
    }
    .batch(&lease.work)
    .unwrap();
    assert!(repo.complete(&lease, &batch, &state).await.unwrap());
    let terminal = sqlx::query_file!("src/history/retention/context.sql", "tenant-a")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!terminal.replay);
}

#[path = "replay/attempts.rs"]
mod attempts;
#[path = "replay/canrover.rs"]
mod canrover;
#[path = "replay/lease_fencing.rs"]
mod lease_fencing;
#[path = "replay/mqtt.rs"]
mod mqtt;
#[path = "replay/mqtt_commissioning.rs"]
mod mqtt_commissioning;
#[path = "replay/mqtt_constraints.rs"]
mod mqtt_constraints;
#[path = "replay/mqtt_fixture.rs"]
mod mqtt_fixture;
#[path = "replay/mqtt_history.rs"]
mod mqtt_history;
#[path = "replay/mqtt_rollback.rs"]
mod mqtt_rollback;
mod support;
