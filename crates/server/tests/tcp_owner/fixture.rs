use fleetiq_domain::{AssetId, TenantId};
use fleetiq_ingestion::{ProtocolChannelId, record_routes::RecordRoute, tcp_custody::RoutePin};
use fleetiq_postgres::PostgresTcpOwner;
use fleetiq_protocol_sdk::record_wire::RecordPins;
use sqlx::PgPool;

pub(super) async fn admit(pool: &PgPool) {
    sqlx::raw_sql(include_str!("reader.sql"))
        .execute(pool)
        .await
        .unwrap();
    grant(pool, pin().reader).await;
}

pub(super) async fn grant(pool: &PgPool, pin: RecordPins) {
    sqlx::query(include_str!(
        "../../../postgres/src/ingestion/protocol_routing/record/admit.sql"
    ))
    .bind("tenant-a")
    .bind(pin.package_id)
    .bind(pin.package_version)
    .bind(pin.digest.as_slice())
    .bind(pin.world)
    .bind(1_i32)
    .bind(pin.execution.as_slice())
    .bind("operator-a")
    .bind(1_i64)
    .execute(pool)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!("grant.sql"))
        .execute(pool)
        .await
        .unwrap();
}

pub(super) fn pin() -> RoutePin {
    RoutePin {
        channel: ProtocolChannelId::new("bench").unwrap(),
        revision: 1.try_into().unwrap(),
        reader: RecordPins::reviewed("test.record".into(), "1".into(), b"fixture"),
    }
}

pub(super) async fn claim(pool: &PgPool) -> PostgresTcpOwner {
    let route = RecordRoute {
        device: AssetId::new("device-a").unwrap(),
        channel: pin().channel,
    };
    PostgresTcpOwner::claim(
        pool,
        &TenantId::new("tenant-a").unwrap(),
        &route,
        b"CR1-000017",
        &pin(),
    )
    .await
    .unwrap()
}

pub(super) fn reset(name: &str) -> Vec<u8> {
    let suite: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/reset.json"
    ))
    .unwrap();
    suite["packets"][name]["hex"]
        .as_str()
        .unwrap()
        .split_whitespace()
        .map(|b| u8::from_str_radix(b, 16).unwrap())
        .collect()
}
