use super::super::super::inspect::{HISTORY, drain_semantics_and_project_once, inspector, read};
use super::*;
use fleetiq_history::{SemanticTick, SemanticWorkRepository};
use fleetiq_ingestion::IngestionDiagnosticsRepository;
use fleetiq_postgres::{PostgresCurrentStateRepository, PostgresSemanticWorkRepository};
use fleetiq_projection::ProjectionMaintenance;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn delayed_anchor_moves_the_reading_but_keeps_both_histories(pool: PgPool) {
    check_late_anchor(&pool, 1_798_106_400_000, "replacement").await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn earlier_anchor_supersedes_a_later_estimate_even_on_the_same_asset(pool: PgPool) {
    check_late_anchor(&pool, 1_798_106_399_000, "original").await;
}

async fn apply_anchor<S>(live: &mut Connection<'_, Unsynced, S>)
where
    S: AsyncFnMut(&mut PgConnection, Delivery<'_>) -> Result<(), Failure>,
{
    live.commit(delivery(&witness(), BASE + 100)).await.unwrap();
    let permit = live
        .host
        .adapter_permit(live.session.as_ref().unwrap())
        .unwrap();
    assert_eq!(
        normaliser::correct(
            &live.pool,
            &permit,
            BOOT,
            2,
            CanroverCorrection::Clock,
            16_384,
            &Unsynced
        )
        .await
        .unwrap(),
        2
    );
}

async fn correct_during_rebuild<S>(live: &mut Connection<'_, Unsynced, S>)
where
    S: AsyncFnMut(&mut PgConnection, Delivery<'_>) -> Result<(), Failure>,
{
    let mut stale = live.pool.begin().await.unwrap();
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *stale)
        .await
        .unwrap();
    sqlx::query!("SELECT revision FROM projection.tenant_heads WHERE tenant_id = 'tenant-a'")
        .fetch_one(&mut *stale)
        .await
        .unwrap();
    apply_anchor(live).await;
    let error = sqlx::query!("SELECT projection.rebuild_current ('tenant-a')")
        .execute(&mut *stale)
        .await
        .unwrap_err();
    assert_eq!(
        error.as_database_error().unwrap().code().as_deref(),
        Some("40001")
    );
    stale.rollback().await.unwrap();
}

async fn check_late_anchor(pool: &PgPool, provisioned: i64, initial: &str) {
    let (mapping, policy) = provision_sender(pool).await;
    let app = inspector(pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &Unsynced,
    );
    live.records = Records::Telemetry {
        provisioned: UnixTimeMillis::new(provisioned),
        template: None,
    };
    live.subscribed(false).await.unwrap();
    let raw = estimated();
    assert!(
        live.commit(input(&raw, LIVE, 0, 50))
            .await
            .unwrap()
            .1
            .is_none()
    );
    drain_semantics_and_project_once(pool, &[SemanticTick::Completed]).await;
    let before = read(&app, initial, "mode", "current").await;
    let original = &before["items"][0]["change"];
    assert_eq!(original["event_at_ms"], (provisioned + 10).to_string());
    assert_eq!(original["source"]["output_index"], 0);
    assert_eq!(original["event_time_basis"], "estimated");
    assert_eq!(original["source"]["device_recorded_at_ms"], json!(null));
    assert_eq!(original["source"]["received_at_ms"], "1798106400050");
    correct_during_rebuild(&mut live).await;
    drain_semantics_and_project_once(pool, &[SemanticTick::Completed]).await;
    assert!(
        live.commit(input(&raw, LIVE, 1, 200))
            .await
            .unwrap()
            .1
            .is_some()
    );
    drain_semantics_and_project_once(pool, &[]).await;
    verify_receipts(pool, &mapping).await;
    for rebuild in [false, true] {
        if rebuild {
            PostgresCurrentStateRepository::new(pool.clone())
                .rebuild(&TenantId::new("tenant-a").unwrap())
                .await
                .unwrap();
        }
        let after = read(&app, "original", "mode", "current").await;
        let corrected = &after["items"][0]["change"];
        assert_eq!(
            corrected["source"]["message_id"],
            original["source"]["message_id"]
        );
        assert_eq!(corrected["event_time_basis"], "anchored");
        assert_eq!(corrected["source"]["device_recorded_at_ms"], json!(null));
        assert_eq!(corrected["source"]["received_at_ms"], "1798106400050");
        assert_eq!(corrected["event_at_ms"], "1798105668010");
        assert_eq!(
            corrected["first_resolution_effective_at_ms"],
            "1798105668010"
        );
        assert_eq!(corrected["value"], json!({"kind":"integer","value":"4"}));
        assert_eq!(corrected["binding_id"], "mode-old");
        assert_eq!(corrected["binding_revision"], "1");
        assert_eq!(corrected["source"]["output_index"], 2048);
        let replaced = read(&app, "replacement", "mode", "current").await;
        assert_eq!(replaced["items"], json!([]));
        let history = read(&app, "original", "mode", HISTORY).await;
        if initial == "original" {
            assert_eq!(history["changes"], json!([corrected, original]));
        } else {
            assert_eq!(history["changes"], json!([corrected]));
            let old = read(&app, initial, "mode", HISTORY).await;
            assert_eq!(old["changes"], json!([original]));
        }
    }
}

async fn verify_receipts(pool: &PgPool, mapping: &Mapping) {
    let route = &mapping.route.route;
    let snapshot = PostgresIngestionDiagnostics::new(pool.clone())
        .snapshot(&route.tenant_id, &route.device_asset_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.frames.len(), 2);
    assert_eq!(snapshot.frames[1].observation_count, Some(1));
}

#[sqlx::test(migrations = false)]
async fn upgrade_keeps_one_input_and_projects_the_preexisting_revisions(pool: PgPool) {
    for migration in fleetiq_postgres::MIGRATOR
        .iter()
        .filter(|m| m.version <= 73)
    {
        sqlx::raw_sql(migration.sql.clone())
            .execute(&pool)
            .await
            .unwrap();
    }
    let (mapping, policy) = provision_sender(&pool).await;
    let app = inspector(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &Unsynced,
    );
    live.records = Records::Telemetry {
        provisioned: UnixTimeMillis::new(1_798_106_399_000),
        template: None,
    };
    live.subscribed(false).await.unwrap();
    live.commit(input(&estimated(), LIVE, 1, 50)).await.unwrap();
    apply_anchor(&mut live).await;
    for migration in fleetiq_postgres::MIGRATOR.iter().filter(|m| m.version > 73) {
        sqlx::raw_sql(migration.sql.clone())
            .execute(&pool)
            .await
            .unwrap();
    }
    assert_eq!(counts(&pool).await, (2, 2, 1, 0));
    let delayed = PostgresSemanticWorkRepository::new(pool.clone())
        .claim()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(delayed.request.id().output_index(), 0);
    drain_semantics_and_project_once(&pool, &[SemanticTick::Completed]).await;
    let newest = read(&app, "original", "mode", "current").await;
    assert_eq!(newest["items"][0]["change"]["source"]["output_index"], 2048);
    sqlx::query!(
        r"
        UPDATE
            history.semantic_work
        SET lease_until_ms = 0
        WHERE tenant_id = 'tenant-a'
            AND output_index = 0
        "
    )
    .execute(&pool)
    .await
    .unwrap();
    drain_semantics_and_project_once(&pool, &[SemanticTick::Completed]).await;
    let page = read(&app, "original", "mode", HISTORY).await;
    assert_eq!(page["changes"][0]["event_at_ms"], "1798105668010");
    assert_eq!(page["changes"][1]["event_at_ms"], "1798106399010");
    let current = read(&app, "original", "mode", "current").await;
    assert_eq!(current["items"], newest["items"]);
    assert_eq!(current["items"][0]["change"], page["changes"][0]);
    verify_history(&app, &current, &page).await;
    verify_archive(&pool).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn mismatched_slot_kind_and_unit_remain_explicit_unresolved_observations(pool: PgPool) {
    use SemanticTick::{Completed, Unresolved};
    let (mapping, policy) = provision_sender(&pool).await;
    let app = inspector(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &Temperature,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let raw = hex(concat!(
        "a86162016168f5617081a361668184190301004600000000784301636275730063737263626131",
        "626d7463746c6d627076820100627371016274301b000001a2a77e4500627471a263616765016373726364676e7373"
    ));
    live.commit(input(&raw, HIST, 1, 50)).await.unwrap();
    drain_semantics_and_project_once(&pool, &[Unresolved, Completed, Unresolved, Unresolved]).await;
    let reasons = sqlx::query_scalar!(
        r#"
        SELECT reason AS "reason!"
        FROM history.semantic_work
        WHERE tenant_id = 'tenant-a'
            AND status = 'unresolved'
        ORDER BY output_index
        "#
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(reasons, ["no_binding", "unit", "value_kind"]);
    let page = read(&app, "original", "voltage", HISTORY).await;
    assert_eq!(page["changes"].as_array().unwrap().len(), 1);
    assert_eq!(page["changes"][0]["source"]["signal_id"], "battery.voltage");
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn an_earlier_anchor_restores_the_best_other_batch(pool: PgPool) {
    let (mapping, policy) = provision_sender(&pool).await;
    let app = inspector(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &Unsynced,
    );
    live.records = Records::Telemetry {
        provisioned: UnixTimeMillis::new(1_798_106_399_000),
        template: None,
    };
    live.subscribed(false).await.unwrap();
    let mut previous = estimated();
    previous[5] = 0x9b;
    let offset = previous.windows(3).position(|k| k == b"bm0").unwrap();
    previous[offset + 3] = 5;
    for raw in [&previous, &estimated()] {
        live.commit(input(raw, LIVE, 1, 50)).await.unwrap();
        drain_semantics_and_project_once(&pool, &[SemanticTick::Completed]).await;
    }
    let before = read(&app, "original", "mode", "current").await;
    assert_eq!(before["items"][0]["change"]["event_at_ms"], "1798106399010");
    apply_anchor(&mut live).await;
    drain_semantics_and_project_once(&pool, &[SemanticTick::Completed]).await;
    let after = read(&app, "original", "mode", "current").await;
    assert_eq!(after["items"][0]["change"]["event_at_ms"], "1798106399005");
    assert_eq!(after["processed_count"], "3");
    PostgresCurrentStateRepository::new(pool.clone())
        .rebuild(&TenantId::new("tenant-a").unwrap())
        .await
        .unwrap();
    let rebuilt = read(&app, "original", "mode", "current").await;
    assert_eq!(after["items"], rebuilt["items"]);
    assert_eq!(after["processed_count"], rebuilt["processed_count"]);
}

async fn verify_history(app: &axum::Router, current: &serde_json::Value, page: &serde_json::Value) {
    let contract: serde_json::Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../contracts/http/dist/openapi.json"
    )))
    .unwrap();
    let validate = |name: &str, body: &serde_json::Value| {
        let schema = json!({
            "$schema":"https://json-schema.org/draft/2020-12/schema",
            "components":{"schemas":contract["components"]["schemas"]},
            "$ref": format!("#/components/schemas/{name}")
        });
        assert!(jsonschema::validator_for(&schema).unwrap().is_valid(body));
    };
    validate("PropertyHistoryPage", page);
    validate("CurrentPropertySnapshot", current);
    let mut path = format!("{HISTORY}&limit=1");
    for (index, basis) in ["anchored", "estimated"].into_iter().enumerate() {
        let part = read(app, "original", "mode", &path).await;
        let change = &part["changes"][0];
        assert_eq!(change, &page["changes"][index]);
        assert_eq!(change["event_time_basis"], basis);
        let token = change["interpretation"].as_str().unwrap();
        let exact = read(app, "original", "mode", &format!("interpretations/{token}")).await;
        assert_eq!(&exact, change);
        validate("PropertyHistoryChange", &exact);
        if index == 0 {
            path.push_str("&after=");
            path.push_str(part["next_after"].as_str().unwrap());
        } else {
            assert!(part["next_after"].is_null());
        }
    }
}

async fn verify_archive(pool: &PgPool) {
    use fleetiq_domain::{
        AssetId, DefinitionVersion, PropertyDefinitionId, PropertyDefinitionRef, SignalTarget,
    };
    use fleetiq_history::{PropertyHistoryQuery, PropertyHistoryView};
    let tenant = TenantId::new("tenant-a").unwrap();
    let query = PropertyHistoryQuery::new(
        SignalTarget::new(
            AssetId::new("original").unwrap(),
            PropertyDefinitionRef::new(
                PropertyDefinitionId::new("mode").unwrap(),
                DefinitionVersion::new(1).unwrap(),
            ),
        ),
        UnixTimeMillis::new(1_798_100_000_000),
        UnixTimeMillis::new(1_798_106_500_000),
        2,
        None,
    )
    .unwrap();
    let page = fleetiq_postgres::PostgresAssetPropertyChangeView::new(pool.clone())
        .list_property(&tenant, &query)
        .await
        .unwrap();
    assert_eq!(page.changes().len(), 2);
    verify_original_retry(pool, page.changes()[1].observation()).await;
    let encoded = fleetiq_archive::encode(&tenant, page.changes()).unwrap();
    assert_eq!(
        fleetiq_archive::decode(&tenant, &encoded).unwrap(),
        page.changes()
    );
}

async fn verify_original_retry(pool: &PgPool, original: &fleetiq_telemetry::DecodedObservation) {
    use fleetiq_ingestion::{
        DecodedObservationAppendOutcome, DecodedObservationBatch, DecodedObservationLog,
    };
    use fleetiq_postgres::{PostgresDecodedObservationLog, PostgresDecodedObservationLogError};
    use fleetiq_telemetry::{
        AcceptedMessage, DecodedMeasurement, DecodedObservation, ObservationTimes,
    };
    let message = AcceptedMessage::new(
        original.id().message_id().clone(),
        original.tenant_id().clone(),
        original.source().device_asset_id().clone(),
        original.decoded_by().clone(),
        original.received_at(),
        AcceptedPayload::new(estimated()),
    );
    let log = PostgresDecodedObservationLog::new(pool.clone());
    let exact = DecodedObservationBatch::new(message.clone(), vec![original.clone()]).unwrap();
    assert_eq!(
        log.append(&exact).await.unwrap(),
        DecodedObservationAppendOutcome::AlreadyPresent
    );
    let omitted = DecodedObservation::new(
        original.id().clone(),
        original.tenant_id().clone(),
        original.source().clone(),
        DecodedMeasurement::new(
            original.value().clone(),
            original.source_unit().cloned(),
            original.quality(),
        )
        .unwrap(),
        ObservationTimes::new(None, original.received_at()),
    );
    let incomplete = DecodedObservationBatch::new(message, vec![omitted]).unwrap();
    assert!(matches!(
        log.append(&incomplete).await,
        Err(PostgresDecodedObservationLogError::IdentityCollision { .. })
    ));
}
