//! Durable provenance, authorization and historical confirmation.
use super::mqtt::{A, ID_A};
use super::mqtt_fixture::binding;
use fleetiq_ingestion::{
    AcceptedMessageLog, ProtocolRouteCommand, ProtocolRouteWrite, ProtocolRoutingRepository,
};
use fleetiq_postgres::{PostgresAcceptedMessageLog, PostgresProtocolRoutingRepository};

use super::*;

const FRAME: &[u8] = b"\x01abcdefghijklmnop\x04gw01\0\0\0\x01";

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn confirmed_retry_never_attempts_an_insert(pool: PgPool) {
    let b = binding(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    let first = repo
        .accept_mqtt(&b, FRAME, UnixTimeMillis::new(1))
        .await
        .unwrap()
        .unwrap();
    // Reject even an INSERT that would resolve to ON CONFLICT DO NOTHING.
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE TRIGGER reject_new_session
            BEFORE INSERT ON ingestion.replay_sessions
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation ();
        " })
    .execute(&pool)
    .await
    .unwrap();
    let retry = repo
        .accept_mqtt(&b, FRAME, UnixTimeMillis::new(2))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retry.received_at(), first.received_at());
    assert_eq!(retry.execution(), first.execution());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn old_fingerprint_confirms_but_only_matching_work_can_run(pool: PgPool) {
    let b = binding(&pool).await;
    // Anchor the trace to the database clock so the old execution is
    // pending but still within the admission window.
    let base = seed_previous_execution(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    let receipt = repo
        .accept_mqtt(&b, A, UnixTimeMillis::new(base + 200))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(receipt.received_at().get() - base, 100);
    assert_eq!(receipt.execution(), &[0xab; 32]);
    assert!(repo.claim().await.unwrap().is_none());
    let current = repo
        .accept_mqtt(&b, FRAME, UnixTimeMillis::new(base + 300))
        .await
        .unwrap()
        .unwrap();
    let lease = repo.claim().await.unwrap().unwrap();
    assert_eq!(lease.work.message().id(), current.id());
    assert!(repo.has_mqtt_origin(&lease.work).await.unwrap());
    let untouched: (i64, i32, Option<i64>) = sqlx::query_as(indoc::indoc! {r"
        SELECT generation,
            attempts,
            lease_until_ms
        FROM ingestion.replay_work
        WHERE tenant_id = 'tenant-a'
            AND message_id = $1
        " })
    .bind(ID_A)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(untouched, (0, 0, None));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn generic_fact_and_work_are_never_adopted_as_mqtt_evidence(pool: PgPool) {
    let b = binding(&pool).await;
    let r = &b.fields().route.route;
    let message = PendingAcceptedMessage::new(
        AcceptedMessageId::new(ID_A).unwrap(),
        r.tenant_id.clone(),
        r.device_asset_id.clone(),
        b.fields().route.release.package().clone(),
        UnixTimeMillis::new(1),
        AcceptedPayload::new(A),
    );
    PostgresAcceptedMessageLog::new(pool.clone())
        .append(&message)
        .await
        .unwrap();
    let repo = PostgresReplayRepository::new(pool.clone());
    assert!(
        repo.accept_mqtt(&b, A, UnixTimeMillis::new(1))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ingestion.replay_sessions")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    let work = PendingReplayWork {
        message,
        context: ReplayContext {
            session: ID_A.into(),
            sequence: 1,
            digest: b.fields().route.release.artifact_digest(),
            world: ProtocolAdmissionWorld::Identity,
            execution: fleetiq_protocol_sdk::replay_wire::replay_fingerprint(),
            pre_state: vec![],
        },
    };
    assert!(repo.enqueue(&work).await.unwrap().is_some());
    let lease = repo.claim().await.unwrap().unwrap();
    assert!(!repo.has_mqtt_origin(&lease.work).await.unwrap());
    assert!(
        repo.accept_mqtt(&b, A, UnixTimeMillis::new(1))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ingestion.mqtt_origins")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn binding_conflicts_and_revocation_hide_existing_acceptance(pool: PgPool) {
    let b = binding(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    let t = UnixTimeMillis::new(105);
    repo.accept_mqtt(&b, A, t).await.unwrap().unwrap();
    for field in [
        "broker",
        "principal",
        "client",
        "generation",
        "issuer",
        "tenant",
    ] {
        let mut changed = b.fields().clone();
        match field {
            "broker" => changed.broker.push('2'),
            "principal" => changed.principal.push('2'),
            "client" => changed.client_id.push('2'),
            "generation" => changed.uplink = changed.uplink.replace("/g1/", "/g2/"),
            "issuer" => {
                changed.authority =
                    fleetiq_domain::ExternalIdentifierAuthority::new("other").unwrap();
            }
            _ => {
                changed.route.route.tenant_id = TenantId::new("tenant-b").unwrap();
                changed.route.release = ProtocolPackageRelease::new(
                    changed.route.route.tenant_id.clone(),
                    b.fields().route.release.package().clone(),
                    b.fields().route.release.artifact_digest(),
                    b.fields().route.release.artifact_size_bytes(),
                );
            }
        }
        assert!(
            repo.accept_mqtt(
                &fleetiq_ingestion::MqttBinding::try_from(changed).unwrap(),
                A,
                t
            )
            .await
            .unwrap()
            .is_none(),
            "{field}"
        );
    }
    for statement in [
        "UPDATE ingestion.mqtt_origins SET broker = 'replacement'",
        "DELETE FROM ingestion.mqtt_origins",
    ] {
        let error = sqlx::query(statement).execute(&pool).await.unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("23514")
        );
    }
    assert!(repo.accept_mqtt(&b, A, t).await.unwrap().is_some());
    let r = &b.fields().route.route;
    let retirement = ProtocolRouteCommand {
        tenant_id: r.tenant_id.clone(),
        device_asset_id: r.device_asset_id.clone(),
        channel_id: r.channel_id.clone(),
        expected_revision: r.revision.get(),
        selection: None,
        actor_id: r.actor_id.clone(),
        recorded_at: t,
    };
    assert!(matches!(
        PostgresProtocolRoutingRepository::new(pool.clone())
            .change(&retirement)
            .await
            .unwrap(),
        ProtocolRouteWrite::Committed(_)
    ));
    assert!(repo.accept_mqtt(&b, A, t).await.unwrap().is_none());
}

async fn seed_previous_execution(pool: &PgPool) -> i64 {
    let mut tx = pool.begin().await.unwrap();
    let base: i64 = sqlx::query_scalar(
        "SELECT floor(extract(epoch FROM transaction_timestamp()) * 1000)::bigint - 300",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    // Simulate a previous release writing an event. Keep every integrity
    // trigger enabled and never rewrite the immutable fingerprint.
    sqlx::raw_sql(indoc::indoc! { r"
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
            'mqtt.v1.971dde68cb52e141afbc1a4b07d3c27aa726cd60561cdb47c099ef8c4fc09d17',
            'device-a',
            protocol_package_id,
            protocol_package_version,
            artifact_sha256,
            'identity-v1',
            1,
            1,
            decode(repeat('ab', 32), 'hex')
        FROM metadata.protocol_package_releases
        WHERE tenant_id = 'tenant-a';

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
            floor(extract(epoch FROM transaction_timestamp()) * 1000)::bigint - 200,
            decode('01000102030405060708090a0b0c0d0e0f0467773031fffffff9', 'hex')
        FROM ingestion.replay_sessions;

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

        INSERT INTO ingestion.mqtt_origins (
            tenant_id,
            message_id,
            device_asset_id,
            event_key,
            channel_id,
            route_revision,
            broker,
            principal,
            client_id,
            uplink,
            authority,
            identifier)
        SELECT tenant_id,
            session_id,
            device_asset_id,
            decode('000102030405060708090a0b0c0d0e0f', 'hex'),
            'lab-a',
            1,
            'broker-a',
            'publisher-a',
            'gateway-a',
            'fiq/v1/t/ta/c/ca/d/da/g/g1/up',
            'lab',
            'gw01'
        FROM ingestion.replay_sessions;
        " })
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    base
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn suspended_tenant_or_removed_identifier_cannot_recover_a_receipt(pool: PgPool) {
    let b = binding(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    let t = UnixTimeMillis::new(105);
    repo.accept_mqtt(&b, A, t).await.unwrap().unwrap();
    for change in [
        "UPDATE metadata.tenants SET is_active = FALSE WHERE tenant_id = 'tenant-a'",
        "UPDATE metadata.tenants SET is_active = TRUE WHERE tenant_id = 'tenant-a'",
        "DELETE FROM metadata.asset_external_identifiers WHERE tenant_id = 'tenant-a'",
    ] {
        sqlx::query(change).execute(&pool).await.unwrap();
        assert_eq!(
            repo.accept_mqtt(&b, A, t).await.unwrap().is_some(),
            change.contains("TRUE")
        );
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn completed_mqtt_event_rejects_an_otherwise_valid_successor(pool: PgPool) {
    use fleetiq_postgres::{PostgresReplayError, PostgresRepositoryError};

    let b = binding(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    repo.accept_mqtt(&b, A, UnixTimeMillis::new(100))
        .await
        .unwrap()
        .unwrap();
    super::mqtt::complete_once(&pool, &b, A, ID_A, 100).await;
    let r = &b.fields().route.route;
    let successor = PendingReplayWork {
        message: PendingAcceptedMessage::new(
            AcceptedMessageId::new("second").unwrap(),
            r.tenant_id.clone(),
            r.device_asset_id.clone(),
            b.fields().route.release.package().clone(),
            UnixTimeMillis::new(101),
            AcceptedPayload::new(FRAME),
        ),
        context: ReplayContext {
            session: ID_A.into(),
            sequence: 2,
            digest: b.fields().route.release.artifact_digest(),
            world: ProtocolAdmissionWorld::Identity,
            execution: fleetiq_protocol_sdk::replay_wire::replay_fingerprint(),
            pre_state: vec![],
        },
    };
    assert!(matches!(repo.enqueue(&successor).await,
        Err(PostgresReplayError::Repository(PostgresRepositoryError::InvariantViolation {constraint: Some(name), ..})) if name == "ck_mqtt_single_turn"
    ));
    assert!(repo.claim().await.unwrap().is_none());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ingestion.accepted_messages")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn invalid_bindings_fail_before_persistence(pool: PgPool) {
    use fleetiq_ingestion::MqttBinding;
    let valid = binding(&pool).await;
    for topic in [
        "fiq/v1/t/ta/c/ca/d/da/g/g1/receipt",
        "fiq/v1/t/ta/c/ca/d/da/g/+/up",
        "fiq/v1/t/ta/c/ca/d/da/g/G1/up",
        "fiq/v1/t/ta/c/ca/d/da/g//up",
        "fiq/v1/t/ta/c/ca/d/da/g/12345678901234567/up",
        "fiq/v1/t/ta/c/ca/d/da/g/g1/up/",
    ] {
        let mut fields = valid.fields().clone();
        fields.uplink = topic.into();
        assert!(MqttBinding::try_from(fields).is_err());
    }
    for field in [
        "broker",
        "client",
        "principal",
        "identifier",
        "policy",
        "tenant",
    ] {
        let mut fields = valid.fields().clone();
        match field {
            "broker" => fields.broker = " ".into(),
            "client" => fields.client_id = "a".repeat(1025),
            "principal" => fields.principal.push('\n'),
            "identifier" => fields.identifier = "G".into(),
            "policy" => fields.route.route.policy_version = None,
            _ => fields.route.route.tenant_id = TenantId::new("other").unwrap(),
        }
        assert!(MqttBinding::try_from(fields).is_err(), "{field}");
    }
}
