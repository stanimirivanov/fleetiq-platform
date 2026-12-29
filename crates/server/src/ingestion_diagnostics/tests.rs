use super::*;
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use fleetiq_domain::{ActorId, TenantId, UnixTimeMillis};
use fleetiq_ingestion::{
    PROTOCOL_ADMISSION_POLICY, ProtocolAdmission, ProtocolAdmissionWorld, ProtocolArtifact,
    ProtocolArtifactStore, ProtocolPackageCatalog, ProtocolPackageRelease,
};
use fleetiq_postgres::{PostgresProtocolArtifactStore, PostgresProtocolPackageCatalog};
use fleetiq_telemetry::{ProtocolPackageId, ProtocolPackageRef, ProtocolPackageVersion};
use serde_json::{Value, json};
use tower::ServiceExt;
const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const ROOT: &str = "/api/v1/tenants/tenant-a/assets/device-a/ingestion-diagnostics";
#[expect(
    clippy::too_many_lines,
    reason = "Keep the setup SQL beside the assertions that exercise the fixture."
)]
async fn setup(pool: &PgPool) -> Router {
    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO metadata.tenants (
            tenant_id)
        VALUES
            (
                'tenant-a'),
            (
                'tenant-b');

        INSERT INTO identity.actors (
            actor_id)
        VALUES (
            'operator-a');

        INSERT INTO identity.external_actor_identities (
            authority_id,
            subject,
            actor_id)
        VALUES (
            'workload',
            'operator',
            'operator-a');

        INSERT INTO identity.tenant_action_grants (
            tenant_id,
            actor_id,
            action)
        VALUES
            (
                'tenant-a',
                'operator-a',
                'protocol.manage'),
            (
                'tenant-b',
                'operator-a',
                'metadata.manage');

        INSERT INTO metadata.asset_type_definitions (
            tenant_id,
            type_id,
            version,
            display_name,
            property_count)
        VALUES (
            'tenant-a',
            'equipment',
            1,
            'Equipment',
            0);

        INSERT INTO metadata.assets (
            tenant_id,
            asset_id,
            type_id,
            type_version,
            display_name)
        VALUES (
            'tenant-a',
            'device-a',
            'equipment',
            1,
            'Device');

        INSERT INTO metadata.communication_devices (
            tenant_id,
            device_asset_id)
        VALUES (
            'tenant-a',
            'device-a');
        " })
    .execute(pool)
    .await
    .unwrap();
    let artifact = ProtocolArtifact::new(b"fixture".to_vec()).unwrap();
    let package = ProtocolPackageRef::new(
        ProtocolPackageId::new("custom.binary").unwrap(),
        ProtocolPackageVersion::new("1").unwrap(),
    );
    let release = ProtocolPackageRelease::new(
        TenantId::new("tenant-a").unwrap(),
        package,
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
    crate::protected_application_router(
        pool.clone(),
        authenticator(pool),
        crate::mutation_guard::MutationGuard::Workload,
    )
}

fn authenticator(pool: &PgPool) -> impl RequestAuthenticator + Clone + use<> {
    let config = crate::ServerConfig::from_values("postgres://localhost/test", "127.0.0.1:0")
        .unwrap()
        .with_bearer_identity(TOKEN, "workload", "operator")
        .unwrap();
    fleetiq_access::CallerAuthenticationService::new(
        crate::bearer_authentication::ConfiguredBearerAuthenticator::new(
            config.bearer_identity().unwrap().clone(),
        ),
        fleetiq_postgres::PostgresActorIdentityResolver::new(pool.clone()),
    )
}

fn request(path: &str, token: bool) -> Request<Body> {
    let mut r = Request::get(path);
    if token {
        r = r.header("authorization", format!("Bearer {TOKEN}"));
    }
    r.body(Body::empty()).unwrap()
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn diagnostics_authorize_before_lookup_and_return_safe_empty_activity(pool: PgPool) {
    let router = setup(&pool).await;
    for (path, token, status) in [
        (ROOT, false, StatusCode::UNAUTHORIZED),
        (
            "/api/v1/tenants/tenant-b/assets/device-a/ingestion-diagnostics",
            true,
            StatusCode::FORBIDDEN,
        ),
        (
            "/api/v1/tenants/tenant-a/assets/missing/ingestion-diagnostics",
            true,
            StatusCode::NOT_FOUND,
        ),
        (ROOT, true, StatusCode::OK),
    ] {
        let response = router.clone().oneshot(request(path, token)).await.unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        if status == StatusCode::OK {
            let spec: Value =
                serde_json::from_str(include_str!("../../../../contracts/http/dist/openapi.json"))
                    .unwrap();
            let example = &spec["components"]["responses"]["IngestionDiagnosticsSucceeded"]["content"]
                ["application/json"]["example"];
            let mut actual = body.clone();
            actual["observed_at_ms"] = example["observed_at_ms"].clone();
            assert_eq!(&actual, example);
            assert_eq!(body["worker_liveness"], "not_observed");
            assert_eq!(body["connection_liveness"], "not_observed");
            assert_eq!(body["frames"], json!([]));
            assert_eq!(body["sources"], json!([]));
            assert_eq!(body["coverage"]["frames_truncated"], false);
        }
    }
    // Identity mapping and policy are rechecked; previously obtained responses
    // grant no authority to a subsequent request after revocation.
    sqlx::query!("DELETE FROM identity.tenant_action_grants WHERE action = 'protocol.manage'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        router.oneshot(request(ROOT, true)).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn populated_diagnostics_conform_and_exclude_private_wire_and_values(pool: PgPool) {
    let router = setup(&pool).await;
    sqlx::raw_sql(indoc::indoc! { r"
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
            'message-safe',
            'device-a',
            'custom.binary',
            '1',
            100,
            'private-wire-sentinel' ::bytea);

        INSERT INTO ingestion.decoded_message_results (
            tenant_id,
            message_id,
            protocol_package_id,
            protocol_package_version,
            observation_count)
        VALUES (
            'tenant-a',
            'message-safe',
            'custom.binary',
            '1',
            1);

        INSERT INTO ingestion.decoded_observations (
            tenant_id,
            message_id,
            protocol_package_id,
            protocol_package_version,
            output_index,
            endpoint_id,
            signal_id,
            value_kind,
            value_text,
            quality)
        VALUES (
            'tenant-a',
            'message-safe',
            'custom.binary',
            '1',
            0,
            'main',
            'temperature',
            'text',
            'private-value-sentinel',
            'good');
        " })
    .execute(&pool)
    .await
    .unwrap();
    let response = router.clone().oneshot(request(ROOT, true)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(!text.contains("private-wire-sentinel") && !text.contains("private-value-sentinel"));
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let contract: Value =
        serde_json::from_str(include_str!("../../../../contracts/http/dist/openapi.json")).unwrap();
    let schema = json!({"$schema":"https://json-schema.org/draft/2020-12/schema",
        "components":{"schemas":contract["components"]["schemas"]},"$ref":"#/components/schemas/IngestionDiagnostics"});
    assert!(jsonschema::validator_for(&schema).unwrap().is_valid(&body));
    assert_eq!(body["frames"][0]["processing"], "decoded");
    assert_eq!(body["sources"][0]["signal_id"], "temperature");
    assert_eq!(body["coverage"]["observations_truncated"], false);
    // A database failure is not an empty healthy response or an SQL diagnostic.
    sqlx::query!("ALTER TABLE ingestion.decoded_observations RENAME TO unavailable_fixture")
        .execute(&pool)
        .await
        .unwrap();
    let response = router.oneshot(request(ROOT, true)).await.unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["title"], "Internal server error");
    assert!(
        !std::str::from_utf8(&bytes)
            .unwrap()
            .contains("decoded_observations")
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn operational_replay_sample_distinguishes_lease_expiry_and_poison(pool: PgPool) {
    use fleetiq_ingestion::ReplayRepository;
    let app = setup(&pool).await;
    sqlx::query!(
        "INSERT INTO identity.tenant_action_grants VALUES ( 'tenant-a', 'operator-a', 'operations.read')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let work = replay_work();
    let repo = fleetiq_postgres::PostgresReplayRepository::new(pool.clone());
    assert!(repo.enqueue(&work).await.unwrap().is_some());
    for (state, sql) in [
        ("eligible", None),
        (
            "leased",
            Some(
                "UPDATE ingestion.replay_work SET generation = 1, attempts = 1, lease_until_ms = 9223372036854775807",
            ),
        ),
        (
            "failed",
            Some(indoc::indoc! { r"
                    UPDATE
                        ingestion.replay_work
                    SET generation = 1,
                        attempts = 1,
                        lease_until_ms = 0,
                        status = 'poisoned'
                    " }),
        ),
    ] {
        if let Some(sql) = sql {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        let response = app
            .clone()
            .oneshot(request("/api/v1/tenants/tenant-a/work-diagnostics", true))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        let replay = value["queues"]
            .as_array()
            .unwrap()
            .iter()
            .find(|q| q["kind"] == "replay")
            .unwrap();
        assert_eq!(replay[state], 1);
        if state == "failed" {
            assert_eq!(replay["failure_categories"], json!([]));
        }
        if state == "eligible" {
            assert_eq!(replay["oldest_sampled_eligible_at_ms"], "100");
        }
        assert!(!String::from_utf8_lossy(&bytes).contains("private-fixture-payload"));
    }
}

fn replay_work() -> fleetiq_ingestion::PendingReplayWork {
    use fleetiq_ingestion::{PendingAcceptedMessage, PendingReplayWork, ReplayContext};
    use fleetiq_telemetry::{AcceptedMessageId, AcceptedPayload};
    let artifact = ProtocolArtifact::new(b"fixture".to_vec()).unwrap();
    PendingReplayWork {
        message: PendingAcceptedMessage::new(
            AcceptedMessageId::new("m").unwrap(),
            TenantId::new("tenant-a").unwrap(),
            fleetiq_domain::AssetId::new("device-a").unwrap(),
            ProtocolPackageRef::new(
                ProtocolPackageId::new("custom.binary").unwrap(),
                ProtocolPackageVersion::new("1").unwrap(),
            ),
            UnixTimeMillis::new(100),
            AcceptedPayload::new(b"private-fixture-payload".as_slice()),
        ),
        context: ReplayContext {
            session: "s".into(),
            sequence: 1,
            digest: artifact.digest(),
            world: ProtocolAdmissionWorld::Identity,
            execution: fleetiq_protocol_sdk::replay_wire::replay_fingerprint(),
            pre_state: vec![],
        },
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn audited_replay_recovery_preserves_pre_state_and_fences_old_effects(pool: PgPool) {
    use crate::work_recovery::tests::{command, grant, send, view};
    use fleetiq_ingestion::{ReplayEffects, ReplayRepository};
    let app = setup(&pool).await;
    grant(&pool).await;
    let work = replay_work();
    let repo = fleetiq_postgres::PostgresReplayRepository::new(pool.clone());
    assert!(repo.enqueue(&work).await.unwrap().is_some());
    let old = repo.claim().await.unwrap().unwrap();
    assert_eq!(
        send(
            &app,
            "replay",
            "active",
            command("retry", old.generation, json!({"id":"m"}))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    // Controlled crash/expiry fixture: terminal work keeps its recorded lease.
    sqlx::query!(
        r"
        UPDATE
            ingestion.replay_work
        SET generation = 3,
            attempts = 3,
            status = 'poisoned',
            lease_until_ms = 0
        "
    )
    .execute(&pool)
    .await
    .unwrap();
    let unsupported = sqlx::query(indoc::indoc! { r#"
        SELECT analytics.recover_work ('tenant-a', 'operator-a', 'unsupported', 'replay', 'retry', '{"id":"m"}', 3, NULL)
        "# })
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(
        unsupported.as_database_error().unwrap().code().as_deref(),
        Some("23505")
    );
    let (_, candidates) = view(&app, "replay").await;
    assert_eq!(candidates["targets"][0]["expected_generation"], "3");
    let retry = command("retry", 3, json!({"id":"m"}));
    let receipt = send(&app, "replay", "retry-a", retry.clone()).await;
    assert_eq!(receipt.0, StatusCode::OK);
    assert_eq!(
        send(&app, "replay", "pause-a", command("pause", 0, json!({})))
            .await
            .0,
        StatusCode::OK
    );
    assert!(repo.claim().await.unwrap().is_none());
    assert_eq!(
        send(&app, "replay", "resume-a", command("resume", 1, json!({})))
            .await
            .0,
        StatusCode::OK
    );
    let current = repo.claim().await.unwrap().unwrap();
    assert_eq!(current.generation, 5);
    assert_eq!(current.work, old.work);
    let (batch, state) = ReplayEffects {
        outputs: vec![],
        state: vec![1],
    }
    .batch(&current.work)
    .unwrap();
    assert!(!repo.complete(&old, &batch, &state).await.unwrap());
    assert!(!repo.poison(&old).await.unwrap());
    assert!(repo.complete(&current, &batch, &state).await.unwrap());
    assert_eq!(send(&app, "replay", "retry-a", retry).await, receipt);
    assert_eq!(
        send(
            &app,
            "replay",
            "completed",
            command("retry", 5, json!({"id":"m"}))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
}
#[sqlx::test(migrations = false)]
async fn recovery_upgrade_retains_old_terminal_work_and_attempt_budget(pool: PgPool) {
    use fleetiq_ingestion::ReplayRepository;
    for migration in fleetiq_postgres::MIGRATOR.iter().filter(|m| m.version < 51) {
        sqlx::raw_sql(migration.sql.clone())
            .execute(&pool)
            .await
            .unwrap();
    }
    let _app = setup(&pool).await;
    let work = replay_work();
    let repo = fleetiq_postgres::PostgresReplayRepository::new(pool.clone());
    assert!(repo.enqueue(&work).await.unwrap().is_some());
    sqlx::query!(
        "UPDATE ingestion.replay_work SET generation = 2, lease_until_ms = 0, status = 'poisoned'"
    )
    .execute(&pool)
    .await
    .unwrap();
    let before: Value =
        sqlx::query_scalar!("SELECT to_jsonb (w) AS \"snapshot!\" FROM ingestion.replay_work w")
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../migrations/0051_audited_work_recovery.sql"
    ))
    .execute(&pool)
    .await
    .unwrap();
    let (after, attempts): (Value, i32) =
        sqlx::query_as("SELECT to_jsonb (w) - 'attempts', attempts FROM ingestion.replay_work w")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(before, after);
    assert_eq!(attempts, 2);
    assert!(
        sqlx::query!(
            r"
            UPDATE
                ingestion.replay_work
            SET generation = 3,
                attempts = 0,
                lease_until_ms = NULL,
                status = 'pending'
            "
        )
        .execute(&pool)
        .await
        .is_err()
    );
    let count: i64 = sqlx::query_scalar!(
        "SELECT count(*) AS \"count!\" FROM identity.tenant_action_grants WHERE action = 'operations.manage'"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn mqtt_diagnostics_protect_missing_evidence_and_never_infer_liveness(pool: PgPool) {
    let router = setup(&pool).await;
    let path = format!("{ROOT}/mqtt");
    for (uri, token, status) in [
        (path.clone(), false, StatusCode::UNAUTHORIZED),
        (
            path.replace("tenant-a", "tenant-b"),
            true,
            StatusCode::FORBIDDEN,
        ),
        (
            path.replace("device-a", "missing"),
            true,
            StatusCode::NOT_FOUND,
        ),
        (path, true, StatusCode::OK),
    ] {
        let response = router.clone().oneshot(request(&uri, token)).await.unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        if status == StatusCode::OK {
            assert_eq!(body.get("adapter"), Some(&Value::Null));
            assert_eq!(body["mqtt_message_ids"], json!([]));
            assert_eq!(body["ingestion"]["worker_liveness"], "not_observed");
            assert_eq!(body["ingestion"]["connection_liveness"], "not_observed");
        }
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn mqtt_diagnostics_separate_adapter_observations_from_stalled_replay(pool: PgPool) {
    use fleetiq_ingestion::ReplayRepository;
    let app = setup(&pool).await;
    let repo = fleetiq_postgres::PostgresReplayRepository::new(pool.clone());
    assert!(repo.enqueue(&replay_work()).await.unwrap().is_some());
    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO ingestion.mqtt_subscriber_evidence (
            tenant_id,
            device_asset_id,
            generation,
            state,
            observed_at)
        VALUES (
            'tenant-a',
            'device-a',
            7,
            'subscribed',
            to_timestamp(
                1));

        UPDATE
            ingestion.replay_work
        SET generation = 1,
            attempts = 1,
            lease_until_ms = 0;
        " })
    .execute(&pool)
    .await
    .unwrap();
    let contract: Value =
        serde_json::from_str(include_str!("../../../../contracts/http/dist/openapi.json")).unwrap();
    let schema = json!({"$schema":"https://json-schema.org/draft/2020-12/schema",
        "components":{"schemas":contract["components"]["schemas"]},"$ref":"#/components/schemas/MqttDiagnostics"});
    let example = &contract["components"]["responses"]["MqttDiagnosticsSucceeded"]["content"]["application/json"]
        ["example"];
    let response = app
        .oneshot(request(&format!("{ROOT}/mqtt"), true))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("private-fixture-payload"));
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(jsonschema::validator_for(&schema).unwrap().is_valid(&body));
    assert_eq!(body["adapter"], example["adapter"]);
    assert_eq!(body["adapter"]["fresh"], false);
    assert_eq!(body["ingestion"]["frames"][0]["processing"], "expired");
    assert_eq!(body["mqtt_message_ids"], json!([]));
}

async fn mqtt_binding(pool: &PgPool) -> fleetiq_ingestion::MqttBinding {
    use fleetiq_domain::ExternalIdentifierAuthority;
    use fleetiq_ingestion::{
        MqttBinding, MqttBindingFields, ProtocolChannelId, ProtocolRouteCommand,
        ProtocolRouteSelection, ProtocolRouteWrite, ProtocolRoutingRepository,
        RegisteredIdentityChannel,
    };
    use fleetiq_protocol_sdk::DeviceIdentityClaim;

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
    let channel = RegisteredIdentityChannel {
        tenant_id: TenantId::new("tenant-a").unwrap(),
        channel_id: ProtocolChannelId::new("lab-a").unwrap(),
        authority: Some(ExternalIdentifierAuthority::new("lab").unwrap()),
        selection: ProtocolRouteSelection {
            package: ProtocolPackageRef::new(
                ProtocolPackageId::new("custom.binary").unwrap(),
                ProtocolPackageVersion::new("1").unwrap(),
            ),
            world: ProtocolAdmissionWorld::Identity,
        },
    };
    let routes = fleetiq_postgres::PostgresProtocolRoutingRepository::new(pool.clone());
    let command = ProtocolRouteCommand {
        tenant_id: channel.tenant_id.clone(),
        device_asset_id: AssetId::new("device-a").unwrap(),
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
    MqttBinding::try_from(MqttBindingFields {
        route: routes.resolve(&channel, &claim).await.unwrap().unwrap(),
        broker: "broker-a".into(),
        principal: "publisher-a".into(),
        client_id: "gateway-a".into(),
        uplink: "fiq/v1/t/ta/c/ca/d/da/g/g1/up".into(),
        authority: channel.authority.unwrap(),
        identifier: "gw01".into(),
    })
    .unwrap()
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn mqtt_diagnostics_list_only_durable_origins_in_frame_order(pool: PgPool) {
    use fleetiq_ingestion::ReplayRepository;
    let app = setup(&pool).await;
    let binding = mqtt_binding(&pool).await;
    let repo = fleetiq_postgres::PostgresReplayRepository::new(pool);
    // Admit the MQTT frames before queuing the intentionally old generic fixture.
    let now = crate::protected_request::now().unwrap().get();
    // MQTT v1 examples A and C, with independently derived tenant-a/device-a IDs.
    let mut frame = *b"\x01\x00\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0a\x0b\x0c\x0d\x0e\x0f\x04gw01\xff\xff\xff\xf9";
    for (key, time) in [(15, now - 1), (16, now)] {
        frame[16] = key;
        repo.accept_mqtt(&binding, &frame, UnixTimeMillis::new(time))
            .await
            .unwrap()
            .unwrap();
    }
    assert!(repo.enqueue(&replay_work()).await.unwrap().is_some());
    let response = app
        .oneshot(request(&format!("{ROOT}/mqtt"), true))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    for private in [
        "private-fixture-payload",
        "gw01",
        "publisher-a",
        "gateway-a",
        "fiq/v1/",
        "broker-a",
        "000102030405060708090a0b0c0d0e",
    ] {
        assert!(!text.contains(private));
    }
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let contract: Value =
        serde_json::from_str(include_str!("../../../../contracts/http/dist/openapi.json")).unwrap();
    let schema = json!({"$schema":"https://json-schema.org/draft/2020-12/schema",
        "components":{"schemas":contract["components"]["schemas"]},"$ref":"#/components/schemas/MqttDiagnostics"});
    assert!(jsonschema::validator_for(&schema).unwrap().is_valid(&body));
    assert_eq!(body["ingestion"]["frames"].as_array().unwrap().len(), 3);
    assert_eq!(
        body["mqtt_message_ids"],
        json!([
            "mqtt.v1.40e42d798896643b64e385be65eca0d0dd9891ee5b8a44c5923b185847b510e6",
            "mqtt.v1.971dde68cb52e141afbc1a4b07d3c27aa726cd60561cdb47c099ef8c4fc09d17"
        ])
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn canrover_diagnostics_recheck_device_authority_and_separate_absence(pool: PgPool) {
    let router = setup(&pool).await;
    let path = format!("{ROOT}/canrover");
    for (url, token, status) in [
        (path.clone(), false, StatusCode::UNAUTHORIZED),
        (
            path.replace("tenant-a", "tenant-b"),
            true,
            StatusCode::FORBIDDEN,
        ),
        (
            path.replace("device-a", "missing"),
            true,
            StatusCode::NOT_FOUND,
        ),
        (path.clone(), true, StatusCode::OK),
    ] {
        let response = router.clone().oneshot(request(&url, token)).await.unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        if status == StatusCode::OK {
            assert!(body["observed_at_ms"].is_i64());
            assert_eq!(body["telemetry_freshness"], "not_observed");
            assert_eq!(body.get("adapter"), Some(&Value::Null));
            let contract: Value =
                serde_json::from_str(include_str!("../../../../contracts/http/dist/openapi.json"))
                    .unwrap();
            let example = &contract["components"]["responses"]["CanroverDiagnosticsSucceeded"]["content"]
                ["application/json"]["example"];
            let mut projected = body;
            projected["observed_at_ms"] = example["observed_at_ms"].clone();
            assert_eq!(&projected, example);
        }
    }
    sqlx::query!("DELETE FROM identity.tenant_action_grants WHERE action = 'protocol.manage'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        router.oneshot(request(&path, true)).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn exact_frame_is_authorized_and_finds_the_omitted_receipt(pool: PgPool) {
    let app = setup(&pool).await;
    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO ingestion.accepted_messages (
            tenant_id,
            message_id,
            device_asset_id,
            protocol_package_id,
            protocol_package_version,
            received_at_ms,
            payload)
        SELECT 'tenant-a',
            'frame/' || lpad(n::text, 2, '0'),
            'device-a',
            'custom.binary',
            '1',
            100,
            'private-wire'::bytea
        FROM generate_series(1, 65) n;
        " })
    .execute(&pool)
    .await
    .unwrap();
    let recent = app.clone().oneshot(request(ROOT, true)).await.unwrap();
    let recent: Value =
        serde_json::from_slice(&to_bytes(recent.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(recent["coverage"]["frames_truncated"], true);
    assert_eq!(recent["frames"][63]["message_id"], "frame/02");
    let path = format!("{ROOT}/frame?message_id=frame%2F01");
    for (url, token, status) in [
        (path.clone(), false, StatusCode::UNAUTHORIZED),
        (
            path.replace("tenant-a", "tenant-b"),
            true,
            StatusCode::FORBIDDEN,
        ),
        (format!("{ROOT}/frame"), true, StatusCode::BAD_REQUEST),
        (
            format!("{path}&message_id=other"),
            true,
            StatusCode::BAD_REQUEST,
        ),
        (format!("{path}&extra=true"), true, StatusCode::BAD_REQUEST),
        (
            format!("{ROOT}/frame?message_id=%20x"),
            true,
            StatusCode::BAD_REQUEST,
        ),
        (
            path.replace("device-a", "missing"),
            true,
            StatusCode::NOT_FOUND,
        ),
        (path.replace("01", "99"), true, StatusCode::NOT_FOUND),
        (path.clone(), true, StatusCode::OK),
    ] {
        let response = app.clone().oneshot(request(&url, token)).await.unwrap();
        assert_eq!(response.status(), status, "{url}");
        assert_eq!(response.headers()["cache-control"], "no-store");
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 2048).await.unwrap()).unwrap();
        if status == StatusCode::OK {
            let contract: Value =
                serde_json::from_str(include_str!("../../../../contracts/http/dist/openapi.json"))
                    .unwrap();
            assert_eq!(
                body,
                contract["components"]["responses"]["IngestionFrameSucceeded"]["content"]["application/json"]
                    ["example"]
            );
        } else {
            assert!(body.get("message_id").is_none());
        }
    }
}

mod attempts;

struct RevokeOnRelease {
    action: &'static str,
    pool: PgPool,
    read_started: std::sync::atomic::AtomicBool,
}

impl RequestAuthenticator for RevokeOnRelease {
    async fn authenticate(
        &self,
        headers: &HeaderMap,
    ) -> Result<fleetiq_access::AuthenticatedActor, ProtectedRequestError> {
        if self
            .read_started
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            sqlx::query!(
                "DELETE FROM identity.tenant_action_grants WHERE action = $1",
                self.action
            )
            .execute(&self.pool)
            .await
            .map_err(|_| ProtectedRequestError::Internal)?;
        }
        protected_request::authenticate(headers, &authenticator(&self.pool)).await
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn exact_frame_withdraws_buffered_evidence_after_grant_removal(pool: PgPool) {
    use fleetiq_ingestion::ReplayRepository;
    let app = setup(&pool).await;
    let repo = fleetiq_postgres::PostgresReplayRepository::new(pool.clone());
    assert!(repo.enqueue(&replay_work()).await.unwrap().is_some());
    let path = format!("{ROOT}/frame?message_id=m");
    let response = app.oneshot(request(&path, true)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = router(
        pool.clone(),
        RevokeOnRelease {
            action: "protocol.manage",
            pool,
            read_started: std::sync::atomic::AtomicBool::new(false),
        },
    )
    .oneshot(request(&path, true))
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 2048).await.unwrap()).unwrap();
    assert!(body.get("message_id").is_none());
}
