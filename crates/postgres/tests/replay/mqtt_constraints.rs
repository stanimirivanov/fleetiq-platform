//! Exercise the database contract independently of host-side validation.
use super::mqtt::{A, ID_A, complete_once};
use super::mqtt_fixture::{binding, provision};
use super::*;
use fleetiq_ingestion::MqttBinding;
use fleetiq_protocol_sdk::replay_wire::replay_fingerprint;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn same_device_and_key_are_independent_across_authorized_tenants(pool: PgPool) {
    let a = binding(&pool).await;
    let artifact = ProtocolArtifact::new(b"replay-fixture-component".to_vec()).unwrap();
    let release = ProtocolPackageRelease::new(
        TenantId::new("tenant-b").unwrap(),
        a.fields().route.release.package().clone(),
        artifact.digest(),
        artifact.size_bytes(),
    );
    PostgresProtocolPackageCatalog::new(pool.clone())
        .register(&release)
        .await
        .unwrap();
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
    let b = provision(&pool, "tenant-b").await;
    let repo = PostgresReplayRepository::new(pool);
    let first = repo
        .accept_mqtt(&a, A, UnixTimeMillis::new(100))
        .await
        .unwrap()
        .unwrap();
    let other = repo
        .accept_mqtt(&b, A, UnixTimeMillis::new(200))
        .await
        .unwrap()
        .unwrap();
    assert_ne!(first.id(), other.id());
    for (binding, expected, time) in [(&b, other, 200), (&a, first, 100)] {
        let retry = repo
            .accept_mqtt(binding, A, UnixTimeMillis::new(300))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(retry.id(), expected.id());
        assert_eq!(retry.received_at().get(), time);
    }
}

fn generic_work(b: &MqttBinding, id: &str, payload: &[u8]) -> PendingReplayWork {
    let route = &b.fields().route;
    PendingReplayWork {
        message: PendingAcceptedMessage::new(
            AcceptedMessageId::new(id).unwrap(),
            route.route.tenant_id.clone(),
            route.route.device_asset_id.clone(),
            route.release.package().clone(),
            UnixTimeMillis::new(100),
            AcceptedPayload::new(payload),
        ),
        context: ReplayContext {
            session: id.into(),
            sequence: 1,
            digest: route.release.artifact_digest(),
            world: ProtocolAdmissionWorld::Identity,
            execution: replay_fingerprint(),
            pre_state: vec![],
        },
    }
}

async fn insert_origin(
    pool: &PgPool,
    tenant: &str,
    id: &str,
    revision: i64,
    gateway: &str,
) -> sqlx::Result<()> {
    sqlx::query(indoc::indoc! { r"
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
        VALUES (
            $1,
            $2,
            'device-a',
            decode(
                '000102030405060708090a0b0c0d0e0f', 'hex'),
            'lab-a',
            $3,
            'broker-a',
            'publisher-a',
            'gateway-a',
            'fiq/v1/t/ta/c/ca/d/da/g/g1/up',
            'lab',
            $4)
        " })
    .bind(tenant)
    .bind(id)
    .bind(revision)
    .bind(gateway)
    .execute(pool)
    .await?;
    Ok(())
}

fn rejected(result: sqlx::Result<()>, constraint: Option<&str>) {
    let error = result.unwrap_err();
    let violation = error.as_database_error().unwrap();
    assert_eq!(violation.code().as_deref(), Some("23514"));
    assert_eq!(violation.constraint(), constraint);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn direct_insert_requires_exact_identity_frame_and_references(pool: PgPool) {
    let b = binding(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    rejected(
        insert_origin(&pool, "tenant-a", ID_A, 1, "gw01").await,
        None,
    );
    for id in ["wrong-id", ID_A] {
        repo.enqueue(&generic_work(&b, id, A))
            .await
            .unwrap()
            .unwrap();
    }
    rejected(
        insert_origin(&pool, "tenant-a", "wrong-id", 1, "gw01").await,
        Some("ck_mqtt_origins_identity"),
    );
    rejected(
        insert_origin(&pool, "tenant-b", ID_A, 1, "gw01").await,
        None,
    );
    rejected(
        insert_origin(&pool, "tenant-a", ID_A, 2, "gw01").await,
        None,
    );
    rejected(
        insert_origin(&pool, "tenant-a", ID_A, 1, "gw02").await,
        None,
    );
    insert_origin(&pool, "tenant-a", ID_A, 1, "gw01")
        .await
        .unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn direct_insert_rejects_malformed_envelope(pool: PgPool) {
    let b = binding(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    let mut payload = A.to_vec();
    payload[17] = 3;
    repo.enqueue(&generic_work(&b, ID_A, &payload))
        .await
        .unwrap()
        .unwrap();
    rejected(
        insert_origin(&pool, "tenant-a", ID_A, 1, "gw01").await,
        None,
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn origin_cannot_attach_to_a_generic_session_with_a_successor(pool: PgPool) {
    let b = binding(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    let work = generic_work(&b, ID_A, A);
    repo.enqueue(&work).await.unwrap().unwrap();
    complete_once(&pool, &b, A, ID_A, 100).await;
    repo.enqueue(&next(&work, vec![])).await.unwrap().unwrap();
    rejected(
        insert_origin(&pool, "tenant-a", ID_A, 1, "gw01").await,
        None,
    );
}
