use super::*;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use fleetiq_history::{
    SemanticHistoryError, SemanticHistoryProcessor, SemanticTick, SemanticWorker,
    StoredObservationRequest, StoredSemanticHistoryError, StoredSemanticHistoryProcessor,
};
use fleetiq_postgres::{
    PostgresAssetPropertyChangeLog, PostgresAssetPropertyChangeLogError,
    PostgresCurrentStateRepository, PostgresDecodedObservationView, PostgresDefinitionRepository,
    PostgresRepositoryError, PostgresSemanticWorkRepository, PostgresSignalBindingRepository,
};
use fleetiq_projection::ProjectionMaintenance;
use fleetiq_semantics::{EventTimeBasis, SignalBindingResolver};
use fleetiq_telemetry::DecodedObservationId;
use serde_json::Value;
use serde_json::json;
use tower::ServiceExt;

pub(super) const HISTORY: &str = "history?start_at_ms=1798100000000&end_at_ms=1798106500000";
const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

pub(super) async fn inspector(pool: &PgPool) -> Router {
    sqlx::raw_sql(include_str!("inspect.sql"))
        .execute(pool)
        .await
        .unwrap();
    let config = crate::ServerConfig::from_values("postgres://localhost/test", "127.0.0.1:0")
        .unwrap()
        .with_bearer_identity(TOKEN, "workload", "operator")
        .unwrap();
    crate::application_router(pool.clone(), &config)
        .await
        .unwrap()
}

pub(super) async fn drain_semantics(pool: &PgPool, expected: &[SemanticTick]) {
    let worker = SemanticWorker::new(
        PostgresSemanticWorkRepository::new(pool.clone()),
        PostgresDecodedObservationView::new(pool.clone()),
        PostgresSignalBindingRepository::new(pool.clone()),
        PostgresDefinitionRepository::new(pool.clone()),
    );
    for tick in expected {
        assert_eq!(&worker.run_once().await.unwrap(), tick);
    }
    assert_eq!(worker.run_once().await.unwrap(), SemanticTick::Idle);
}

pub(super) async fn drain_semantics_and_project_once(pool: &PgPool, expected: &[SemanticTick]) {
    drain_semantics(pool, expected).await;
    PostgresCurrentStateRepository::new(pool.clone())
        .tick()
        .await
        .unwrap();
}

pub(super) async fn read(app: &Router, asset: &str, property: &str, path: &str) -> Value {
    let uri =
        format!("/api/v1/tenants/tenant-a/assets/{asset}/properties/{property}/versions/1/{path}");
    let (status, body) = get(app, &uri).await;
    assert_eq!(status, StatusCode::OK);
    body
}

async fn get(app: &Router, uri: &str) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::get(uri)
                .header("authorization", format!("Bearer {TOKEN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    assert_eq!(response.headers()["cache-control"], "no-store");
    (
        status,
        serde_json::from_slice(&to_bytes(response.into_body(), 262_144).await.unwrap()).unwrap(),
    )
}

struct Voltage;

impl BootTurn for Voltage {
    async fn execute(
        &self,
        release: &ProtocolPackageRelease,
        payload: &[u8],
    ) -> Result<(LiveRequest, LiveDisposition), Failure> {
        let (request, mut disposition) = EmptyTurn.execute(release, payload).await?;
        if let LiveDisposition::Processed(response) = &mut disposition {
            for (dt, value, quality) in [(0_u64, "51.12", "good"), (6, "100.01", "uncertain")] {
                response.turn.as_mut().unwrap().outputs.push(
                    serde_json::from_value(json!({
                        "endpoint":"a1","signal":"battery.voltage","unit":"V",
                        "quality":quality,"time":BASE + dt,"value":{"Decimal":value}
                    }))
                    .unwrap(),
                );
            }
        }
        Ok((request, disposition))
    }
}

async fn reject_receipt_replay(pool: &PgPool, mapping: &Mapping, app: &Router) {
    let source = read(app, "original", "voltage", "current").await;
    let message = source["items"][0]["change"]["source"]["message_id"]
        .as_str()
        .unwrap();
    let request = StoredObservationRequest::new(
        mapping.route.route.tenant_id.clone(),
        DecodedObservationId::new(
            AcceptedMessageId::new(message).unwrap(),
            mapping.route.release.package().clone(),
            0,
        ),
        UnixTimeMillis::new(1_798_106_400_050),
        EventTimeBasis::ReceivedAt,
    );
    let service = StoredSemanticHistoryProcessor::new(
        PostgresDecodedObservationView::new(pool.clone()),
        SemanticHistoryProcessor::new(
            SignalBindingResolver::new(
                PostgresSignalBindingRepository::new(pool.clone()),
                PostgresDefinitionRepository::new(pool.clone()),
            ),
            PostgresAssetPropertyChangeLog::new(pool.clone()),
        ),
    );
    let error = service.process(&request).await.unwrap_err();
    assert!(matches!(
        error,
        StoredSemanticHistoryError::Processing(SemanticHistoryError::Append {
            source: PostgresAssetPropertyChangeLogError::Repository(
                PostgresRepositoryError::InvariantViolation {
                    constraint: Some(ref constraint),
                    ..
                }
            ),
            ..
        }) if constraint == "ck_asset_property_change_lineage"
    ));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn inspect_resolves_each_voltage_at_its_frame_time(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let app = inspector(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &Voltage,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let raw = hex(concat!(
        "a86162016168f5617081a361668284190301004213f801841903010642271101",
        "636275730063737263626131626d7463746c6d62707682010062737101627430",
        "1b000001a2a77e4500627471a263616765016373726364676e7373"
    ));
    assert!(
        live.commit(input(&raw, HIST, 1, 50))
            .await
            .unwrap()
            .1
            .is_some()
    );
    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql(include_str!("inspect_grants.sql"))
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    drain_semantics_and_project_once(&pool, &[SemanticTick::Completed; 2]).await;

    reject_receipt_replay(&pool, &mapping, &app).await;

    for (asset, binding, index, at, volts, quality) in [
        ("original", "first", 0, "1798106400000", "51.1200", "good"),
        (
            "replacement",
            "next",
            1,
            "1798106400006",
            "100.0100",
            "uncertain",
        ),
    ] {
        let snapshot = read(&app, asset, "voltage", "current").await;
        let change = &snapshot["items"][0]["change"];
        assert_eq!(change["value"], json!({"kind":"decimal","value":volts}));
        assert_eq!(change["source_unit"], "V");
        assert_eq!(change["quality"], quality);
        assert_eq!(change["asset_id"], asset);
        assert_eq!(change["binding_id"], binding);
        assert_eq!(change["event_at_ms"], at);
        assert_eq!(change["first_resolution_effective_at_ms"], at);
        assert_eq!(change["source"]["device_recorded_at_ms"], at);
        assert_eq!(change["event_time_basis"], "device_recorded");
        assert_eq!(change["source"]["received_at_ms"], "1798106400050");
        assert_eq!(change["source"]["device_asset_id"], "device-a");
        assert_eq!(change["source"]["endpoint_id"], "a1");
        assert_eq!(change["source"]["signal_id"], "battery.voltage");
        assert_eq!(change["source"]["output_index"], index);
        let history = read(&app, asset, "voltage", HISTORY).await;
        assert_eq!(history["changes"], json!([change]));
        let token = change["interpretation"].as_str().unwrap();
        let exact = read(&app, asset, "voltage", &format!("interpretations/{token}")).await;
        assert_eq!(exact, *change);
    }
    for tenant in ["tenant-b", "tenant-a"] {
        if tenant == "tenant-a" {
            sqlx::query!(
                "DELETE FROM identity.tenant_action_grants WHERE action = 'telemetry.read'"
            )
            .execute(&pool)
            .await
            .unwrap();
        }
        for path in ["current", HISTORY] {
            let uri = format!(
                "/api/v1/tenants/{tenant}/assets/original/properties/voltage/versions/1/{path}"
            );
            let (status, denial) = get(&app, &uri).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert!(!denial.to_string().contains("51.12"));
        }
    }
}
