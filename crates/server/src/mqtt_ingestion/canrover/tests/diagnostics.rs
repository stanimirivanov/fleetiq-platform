use super::*;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use serde_json::{Value, json};
use tower::ServiceExt;

const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

pub(super) async fn operator(pool: &PgPool) -> Router {
    sqlx::raw_sql(indoc::indoc! { r"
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
                'protocol.manage');
        " })
    .execute(pool)
    .await
    .unwrap();
    let config = crate::ServerConfig::from_values("postgres://localhost/test", "127.0.0.1:0")
        .unwrap()
        .with_bearer_identity(TOKEN, "workload", "operator")
        .unwrap();
    let auth = fleetiq_access::CallerAuthenticationService::new(
        crate::bearer_authentication::ConfiguredBearerAuthenticator::new(
            config.bearer_identity().unwrap().clone(),
        ),
        fleetiq_postgres::PostgresActorIdentityResolver::new(pool.clone()),
    );
    crate::protected_application_router(
        pool.clone(),
        auth,
        crate::mutation_guard::MutationGuard::Workload,
    )
}

pub(super) async fn read(router: &Router, tenant: &str) -> Value {
    let path = format!("/api/v1/tenants/{tenant}/assets/device-a/ingestion-diagnostics/canrover");
    let request = Request::get(path)
        .header("authorization", format!("Bearer {TOKEN}"))
        .body(Body::empty())
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let bytes = to_bytes(response.into_body(), 65_536).await.unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    for private in [
        TOKEN,
        "demo",
        "CR1-000017",
        "fms/",
        "sender",
        "receiver",
        "lab",
        "canrover.v1.",
        "5becc32e",
        "malformed",
        "invalid_boot",
        "payload",
        "digest",
        "topic",
    ] {
        assert!(!text.contains(private), "{private}");
    }
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let contract: Value = serde_json::from_str(include_str!(
        "../../../../../../contracts/http/dist/openapi.json"
    ))
    .unwrap();
    let schema = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "components": {"schemas": contract["components"]["schemas"]},
        "$ref": "#/components/schemas/CanroverDiagnostics"
    });
    let validator = jsonschema::validator_for(&schema).unwrap();
    validator.validate(&body).unwrap();
    body
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn canrover_diagnostics_distinguish_damage_conflict_and_worker_catch_up(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    seed_second(
        &pool,
        &RegisteredIdentityChannel {
            tenant_id: TenantId::new("tenant-b").unwrap(),
            channel_id: mapping.route.route.channel_id.clone(),
            authority: Some(mapping.authority.clone()),
            selection: mapping.route.route.selection.clone().unwrap(),
        },
    )
    .await;
    let app = operator(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let frame = boot("publish_cbor_hex");
    live.commit(delivery(&frame, 50)).await.unwrap();
    live.commit(delivery(&frame[..3], 60)).await.unwrap();
    live.commit(delivery(&quarantine::invalid_boot(frame), 70))
        .await
        .unwrap();

    let body = read(&app, "tenant-a").await;
    let record = json!({"ring":"e", "boot":412, "sequence":1129});
    let accepted = &body["records"]["items"][0];
    assert_eq!(accepted["record"], record);
    assert_eq!(accepted["outcome"], "accepted");
    assert_eq!(accepted["application"], "queued");
    let rejected = &body["quarantines"]["items"];
    assert_eq!(rejected[0]["record"], record);
    assert_eq!(rejected[0]["disposition"], "conflict");
    assert_eq!(rejected[0]["outcome"], "quarantined");
    assert_eq!(rejected[0]["winner"], "accepted");
    assert_eq!(rejected[1]["disposition"], "unverified");
    assert_eq!(rejected[1].get("record"), Some(&Value::Null));
    assert_eq!(rejected[1].get("outcome"), Some(&Value::Null));
    assert_eq!(rejected[1].get("winner"), Some(&Value::Null));

    let empty = read(&app, "tenant-b").await;
    assert_eq!(empty["records"]["items"], json!([]));
    assert_eq!(empty["quarantines"]["items"], json!([]));
    let consumer = CanroverConsumer::open(
        (*pool.connect_options()).clone(),
        TenantId::new("tenant-a").unwrap(),
    )
    .await
    .unwrap();
    assert!(consumer.consume_one().await.unwrap());
    let after = read(&app, "tenant-a").await;
    assert_eq!(after["records"]["items"][0]["application"], "completed");
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn canrover_diagnostics_bound_timing_waits_and_isolate_repeated_quarantines(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let app = operator(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let permit = live
        .host
        .adapter_permit(live.session.as_ref().unwrap())
        .unwrap();
    live.adapter = Some(
        PostgresIngestionDiagnostics::new(pool.clone())
            .begin_canrover_connection(permit)
            .await
            .unwrap(),
    );
    live.refresh().await;
    let rejected = quarantine::invalid_boot(boot("publish_cbor_hex"));
    let (blocked, _) = live.commit(delivery(&rejected, 1)).await.unwrap();
    let mut held = pool.begin().await.unwrap();
    sqlx::query!("LOCK TABLE ingestion.canrover_receipt_timings IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(1),
        live.receipt_observed(&blocked, Duration::from_millis(3)),
    )
    .await
    .expect("the database must abandon blocked advisory writes before the callback deadline");
    held.rollback().await.unwrap();
    let before = read(&app, "tenant-a").await;
    assert_eq!(before["receipts"]["items"], json!([]));
    assert_eq!(before["quarantines"]["items"][0]["disposition"], "first");
    for i in 2..=10 {
        let wire = if i == 10 {
            boot("publish_cbor_hex")
        } else {
            rejected.clone()
        };
        let (proof, receipt) = live.commit(delivery(&wire, i)).await.unwrap();
        assert!(receipt.is_some());
        live.authorize(&proof, Effect::Receipt(ACK)).await.unwrap();
        live.authorize(&proof, Effect::Settle(EVENT)).await.unwrap();
        live.receipt_observed(&proof, Duration::from_millis(i + 10))
            .await;
    }
    let body = read(&app, "tenant-a").await;
    for family in ["quarantines", "receipts"] {
        let sample = &body[family];
        assert_eq!(sample["truncated"], true);
        assert_eq!(sample["items"].as_array().unwrap().len(), 8);
        assert_eq!(sample["items"][0]["received_at_ms"], 10);
        assert_eq!(sample["items"][7]["received_at_ms"], 3);
    }
    assert_eq!(body["receipts"]["items"][0]["latency_ms"], 20);
    assert_eq!(body["receipts"]["items"][1]["latency_ms"], 19);
    assert_eq!(body["receipts"]["items"][0]["outcome"], "quarantined");
    assert_eq!(body["quarantines"]["items"][0]["disposition"], "conflict");
    assert_eq!(body["quarantines"]["items"][1]["disposition"], "repeat");
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn canrover_diagnostics_only_return_eight_recent_acceptances(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let app = operator(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let mut frame = boot("publish_cbor_hex");
    let offset = frame.windows(4).position(|k| k == b"bsq\x19").unwrap() + 5;
    for index in 1_u8..=9 {
        frame[offset] = index;
        live.commit(delivery(&frame, u64::from(index)))
            .await
            .unwrap();
    }
    let body = read(&app, "tenant-a").await;
    assert_eq!(body["records"]["truncated"], true);
    let records = body["records"]["items"].as_array().unwrap();
    assert_eq!(records.len(), 8);
    assert_eq!(records[0]["record"]["sequence"], 1033);
    assert_eq!(records[7]["record"]["sequence"], 1026);
    assert_eq!(body["receipts"]["truncated"], false);
    assert_eq!(body["quarantines"]["truncated"], false);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn canrover_diagnostics_count_missing_events_only_inside_the_raw_window(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let app = operator(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let mut frame = boot("publish_cbor_hex");
    append_orphan(&pool, &mapping, &frame).await;
    let offset = frame.windows(4).position(|k| k == b"bsq\x19").unwrap() + 5;
    for index in 1_u8..=8 {
        frame[offset] = index;
        live.commit(delivery(&frame, u64::from(index)))
            .await
            .unwrap();
    }

    let body = read(&app, "tenant-a").await;
    let sample = &body["records"];
    assert_eq!(sample["truncated"], true);
    assert_eq!(sample["missing_events"], 1);
    let records = sample["items"].as_array().unwrap();
    assert_eq!(records.len(), 7);
    assert_eq!(records[0]["received_at_ms"], 8);
    assert_eq!(records[6]["received_at_ms"], 2);

    for index in 9_u8..=16 {
        frame[offset] = index;
        live.commit(delivery(&frame, 100 + u64::from(index)))
            .await
            .unwrap();
    }
    let body = read(&app, "tenant-a").await;
    let sample = &body["records"];
    assert_eq!(sample["truncated"], true);
    assert_eq!(sample["missing_events"], 0);
    assert_eq!(sample["items"].as_array().unwrap().len(), 8);
    assert_eq!(sample["items"][7]["received_at_ms"], 109);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn canrover_diagnostics_timings_require_exact_evidence_and_remain_immutable(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let frame = boot("publish_cbor_hex");
    let (proof, _) = live.commit(delivery(&frame, 100)).await.unwrap();
    let id = proof.timing.unwrap().id;
    let key = id.as_str();
    let insert = async |tenant: &str,
                        device: &str,
                        message: &str,
                        outcome: &str,
                        received: i64,
                        recovery: bool,
                        latency: i32| {
        sqlx::query!(
            r"
            INSERT INTO ingestion.canrover_receipt_timings (
                tenant_id,
                device_asset_id,
                message_id,
                outcome,
                received_at_ms,
                recovery,
                latency_ms)
            VALUES (
                $1,
                $2,
                $3,
                $4,
                $5,
                $6,
                $7)
            ",
            tenant,
            device,
            message,
            outcome,
            received,
            recovery,
            latency
        )
        .execute(&pool)
        .await
    };
    live.commit(delivery(&quarantine::invalid_boot(frame), 200))
        .await
        .unwrap();
    for (tenant, device, message, outcome, arrival, recovery) in [
        ("tenant-b", "device-a", key, "accepted", 100, false),
        ("tenant-a", "device-b", key, "accepted", 100, false),
        ("tenant-a", "device-a", "absent", "accepted", 100, false),
        ("tenant-b", "device-a", key, "quarantined", 200, false),
        ("tenant-a", "device-b", key, "quarantined", 200, false),
        ("tenant-a", "device-a", key, "quarantined", 100, false),
        ("tenant-a", "device-a", key, "quarantined", 200, true),
    ] {
        let failure = insert(tenant, device, message, outcome, arrival, recovery, 0)
            .await
            .unwrap_err();
        assert_eq!(
            failure.as_database_error().unwrap().code().as_deref(),
            Some("P0002")
        );
    }
    for (outcome, arrival, latency) in [
        ("accepted", -1, 0),
        ("accepted", 100, -1),
        ("unknown", 200, 0),
    ] {
        let failure = insert(
            "tenant-a", "device-a", key, outcome, arrival, false, latency,
        )
        .await
        .unwrap_err();
        let db = failure.as_database_error().unwrap();
        assert_eq!(db.code().as_deref(), Some("23514"));
        assert_eq!(db.constraint(), Some("ck_canrover_receipt_timing"));
    }
    insert("tenant-a", "device-a", key, "quarantined", 200, false, 5)
        .await
        .unwrap();
    assert_only_immutable_quarantine(&pool).await;
}

async fn assert_only_immutable_quarantine(pool: &PgPool) {
    for statement in [
        "UPDATE ingestion.canrover_receipt_timings SET latency_ms = 9",
        "DELETE FROM ingestion.canrover_receipt_timings",
    ] {
        let failure = sqlx::query(statement).execute(pool).await.unwrap_err();
        let db = failure.as_database_error().unwrap();
        assert_eq!(db.code().as_deref(), Some("23514"));
        assert!(db.message().contains("immutable"));
    }
    let rows = sqlx::query!(
        r"
        SELECT ring,
            boot,
            ring_sequence,
            latency_ms,
            outcome
        FROM ingestion.canrover_receipt_timings
        "
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].ring, "e");
    assert_eq!(rows[0].boot, 412);
    assert_eq!(rows[0].ring_sequence, 1129);
    assert_eq!(rows[0].latency_ms, 5);
    assert_eq!(rows[0].outcome, "quarantined");
}
