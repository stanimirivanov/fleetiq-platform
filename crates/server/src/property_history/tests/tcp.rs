use super::*;
use fleetiq_domain::{AssetId, TenantId, UnixTimeMillis};
use fleetiq_ingestion::{
    tcp_catalogue::Observations,
    tcp_custody::{Claim, Proposal, RecordCopy},
};

use crate::tcp_fixture as fixture;
use fleetiq_protocol_host::record::{Phase, Preflight, expected_packet, preflight};

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn tcp_level_reaches_authorized_history_once(pool: PgPool) {
    for sql in [
        include_str!("../../../tests/tcp_owner/setup.sql"),
        include_str!("tcp.sql"),
    ] {
        sqlx::raw_sql(sql).execute(&pool).await.unwrap();
    }
    let suite: Value = serde_json::from_str(include_str!(
        "../../../../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/base.json"
    ))
    .unwrap();
    let packet: Vec<_> = suite["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "two_buses")
        .unwrap()["hex"]
        .as_str()
        .unwrap()
        .split_whitespace()
        .map(|b| u8::from_str_radix(b, 16).unwrap())
        .collect();
    let Preflight::Ready(checked) = preflight(&packet, Phase::Authorized) else {
        panic!()
    };
    let items = checked
        .telemetry(&expected_packet(&packet).unwrap())
        .unwrap();
    let tenant = TenantId::new("tenant-a").unwrap();
    let device = AssetId::new("device-a").unwrap();
    let copy = RecordCopy::new(&tenant, &device, &packet[14..94]).unwrap();
    fixture::admit(&pool).await;
    let owner = fixture::claim(&pool).await;
    let custody = owner.custody();
    let proposal = Proposal {
        pin: fixture::pin(),
        period: Some(0),
        received_at: UnixTimeMillis::new(1_700_000_010_000),
    };
    let claims = [Claim::valid(copy, &proposal)];
    for catalogue in [1_i16, 2] {
        sqlx::query(include_str!("../../../tests/tcp_owner/assignment.sql"))
            .bind(catalogue)
            .bind(0_i32)
            .execute(&pool)
            .await
            .unwrap();
        let plan = custody
            .prepare_bench(copy, &proposal.pin, Observations::decode(items[0]).unwrap())
            .await
            .unwrap();
        custody.settle_bench(&claims, 0, &plan).await.unwrap();
    }
    sqlx::raw_sql(include_str!("interrupt.sql"))
        .execute(&pool)
        .await
        .unwrap();
    assert!(custody.publish_bench_once().await.is_err());
    let counts: (i64, i64, i64, i64, i64) = sqlx::query_as(include_str!("rollback.sql"))
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(counts, (0, 0, 0, 0, 0));
    sqlx::query("DROP TRIGGER interrupt_projection ON ingestion.tcp_signal_projections")
        .execute(&pool)
        .await
        .unwrap();
    let recovered = fleetiq_postgres::PostgresRecordCustody::new(pool.clone());
    assert!(recovered.publish_bench_once().await.unwrap());
    assert!(!custody.publish_bench_once().await.unwrap());
    let worker = crate::semantic_worker::semantic_worker(&pool);
    assert!(matches!(
        worker.run_once().await.unwrap(),
        fleetiq_history::SemanticTick::Completed
    ));
    assert!(matches!(
        worker.run_once().await.unwrap(),
        fleetiq_history::SemanticTick::Idle
    ));
    check_history(app(&pool)).await;
}

async fn check_history(app: Router) {
    let root = ROOT.replace("electrical.voltage", "bench.level");
    let url = format!("{root}/history?start_at_ms=1700000000000&end_at_ms=1700000001000");
    assert_eq!(
        app.clone()
            .oneshot(request(&url, false))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let (status, page) = response(&app, &url).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["changes"].as_array().unwrap().len(), 1);
    let change = &page["changes"][0];
    assert_eq!(change["value"], json!({"kind":"decimal","value":"5112"}));
    assert_eq!(change["binding_id"], "level-binding");
    assert_eq!(change["binding_revision"], "1");
    assert_eq!(change["source"]["protocol_package_id"], "test.record");
    assert_eq!(change["source"]["received_at_ms"], "1700000010000");
    assert_eq!(change["source"]["endpoint_id"], "can0");
    assert_eq!(change["source"]["signal_id"], "bench.level");
    assert_eq!(change["source"]["output_index"], 0);
    assert_eq!(change["event_time_basis"], "device_recorded");
    assert_eq!(change["event_at_ms"], "1700000000000");
    let token = change["interpretation"].as_str().unwrap();
    let (status, exact) = response(&app, &format!("{root}/interpretations/{token}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(&exact, change);
}
