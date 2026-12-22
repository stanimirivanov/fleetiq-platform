//! MQTT host registration and resolution for synthetic replay tests.
use fleetiq_domain::ExternalIdentifierAuthority;
use fleetiq_ingestion::{
    MqttBinding, MqttBindingFields, ProtocolChannelId, ProtocolRouteCommand,
    ProtocolRouteSelection, ProtocolRouteWrite, ProtocolRoutingRepository,
    RegisteredIdentityChannel,
};
use fleetiq_postgres::PostgresProtocolRoutingRepository;
use fleetiq_protocol_sdk::DeviceIdentityClaim;

use super::*;

pub(super) async fn binding(pool: &PgPool) -> MqttBinding {
    seed(pool).await;
    provision(pool, "tenant-a").await
}

pub(super) async fn provision(pool: &PgPool, tenant: &str) -> MqttBinding {
    let channel = channel(tenant);

    sqlx::query(indoc::indoc! { r"
        INSERT INTO metadata.asset_external_identifiers (
            tenant_id,
            asset_id,
            identifier_kind,
            authority,
            identifier_value)
        VALUES (
            $1,
            'device-a',
            'gateway',
            'lab',
            'gw01');
        " })
    .bind(tenant)
    .execute(pool)
    .await
    .unwrap();
    let routes = PostgresProtocolRoutingRepository::new(pool.clone());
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
    resolve(pool, tenant).await
}

fn channel(tenant: &str) -> RegisteredIdentityChannel {
    RegisteredIdentityChannel {
        tenant_id: TenantId::new(tenant).unwrap(),
        channel_id: ProtocolChannelId::new("lab-a").unwrap(),
        authority: Some(ExternalIdentifierAuthority::new("lab").unwrap()),
        selection: ProtocolRouteSelection {
            package: ProtocolPackageRef::new(
                ProtocolPackageId::new("fixture.custom").unwrap(),
                ProtocolPackageVersion::new("1").unwrap(),
            ),
            world: ProtocolAdmissionWorld::Identity,
        },
    }
}

pub(super) async fn resolve(pool: &PgPool, tenant: &str) -> MqttBinding {
    let routes = PostgresProtocolRoutingRepository::new(pool.clone());
    let channel = channel(tenant);
    let suffix = if tenant == "tenant-a" { "a" } else { "b" };
    let claim = DeviceIdentityClaim::new("gateway".into(), "gw01".into()).unwrap();
    MqttBinding::try_from(MqttBindingFields {
        route: routes.resolve(&channel, &claim).await.unwrap().unwrap(),
        broker: "broker-a".into(),
        principal: format!("publisher-{suffix}"),
        client_id: format!("gateway-{suffix}"),
        uplink: format!("fiq/v1/t/t{suffix}/c/c{suffix}/d/d{suffix}/g/g1/up"),
        authority: channel.authority.unwrap(),
        identifier: "gw01".into(),
    })
    .unwrap()
}

pub(super) async fn overlapping_bindings(pool: &PgPool) -> (MqttBinding, MqttBinding) {
    let a = binding(pool).await;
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
    let b = provision(pool, "tenant-b").await;
    (a, b)
}
