//! Broker-scoped MQTT authorization against current registered PostgreSQL routes.
use super::mqtt::{A, ID_A, complete_once};
use super::mqtt_fixture::{binding, overlapping_bindings};
use super::*;
use fleetiq_access::{
    ManageMetadata, ManageProtocols, TenantAuthorizationError, TenantAuthorizationService,
};
use fleetiq_domain::ExternalIdentifierAuthority;
use fleetiq_ingestion::mqtt::{
    MqttBinding, MqttCandidate, MqttCommissioning, MqttDelivery, MqttExclusiveGrant,
};
use fleetiq_ingestion::{ProtocolRouteWrite, ProtocolRoutingService};
use fleetiq_postgres::{PostgresProtocolRoutingRepository, PostgresTenantAccessPolicy};
use fleetiq_protocol_sdk::DeviceIdentityClaim;
use fleetiq_telemetry::ProtocolArtifactDigest;

type Routing = ProtocolRoutingService<PostgresProtocolRoutingRepository>;

fn grant(binding: &MqttBinding, adapter: &str, receipt: &str) -> MqttExclusiveGrant {
    let fields = binding.fields();
    MqttExclusiveGrant {
        broker: "broker-a".into(),
        principal: fields.principal.clone(),
        client_id: fields.client_id.clone(),
        uplink: fields.uplink.clone(),
        receipt: receipt.into(),
        adapter_principal: adapter.into(),
        adapter_client_id: format!("{adapter}-client"),
        active: true,
    }
}

fn delivery<'a>(binding: &'a MqttBinding, grant: &'a MqttExclusiveGrant) -> MqttDelivery<'a> {
    let route = &binding.fields().route.route;
    MqttDelivery {
        broker: &grant.broker,
        tenant: &route.tenant_id,
        channel: &route.channel_id,
        adapter_principal: &grant.adapter_principal,
        adapter_client_id: &grant.adapter_client_id,
        topic: &grant.uplink,
        qos: 1,
        retained: false,
        has_properties: false,
    }
}

const RECEIPT_A: &str = "fiq/v1/t/ta/c/ca/d/da/g/g1/receipt";
const RECEIPT_B: &str = "fiq/v1/t/tb/c/cb/d/db/g/g1/receipt";

fn claim() -> DeviceIdentityClaim {
    DeviceIdentityClaim::new("gateway".into(), "gw01".into()).unwrap()
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn overlapping_identifiers_resolve_only_under_their_assigned_adapter(pool: PgPool) {
    let (a, b) = overlapping_bindings(&pool).await;
    let routing = Routing::new(PostgresProtocolRoutingRepository::new(pool));
    let mut registry = MqttCommissioning::new("broker-a".into(), vec![]).unwrap();
    let ga = grant(&a, "adapter-a", RECEIPT_A);
    let gb = grant(&b, "adapter-b", RECEIPT_B);
    registry
        .commission(
            &routing,
            vec![a.clone(), b.clone()],
            vec![gb.clone(), ga.clone()],
        )
        .await
        .unwrap();
    for (binding, owner, foreign) in [(&a, &ga, &gb), (&b, &gb, &ga)] {
        let candidate = registry
            .resolve(&routing, delivery(binding, owner))
            .await
            .unwrap();
        let authorized = registry
            .authorize(&routing, &candidate, &claim())
            .await
            .unwrap();
        assert_eq!(authorized.binding().fields().route, binding.fields().route);
        assert_eq!(authorized.receipt_topic(), owner.receipt);
        let spoof = MqttDelivery {
            topic: &foreign.uplink,
            ..delivery(binding, owner)
        };
        assert!(registry.resolve(&routing, spoof).await.is_err());
        let impersonation = MqttDelivery {
            adapter_principal: &foreign.adapter_principal,
            adapter_client_id: &foreign.adapter_client_id,
            ..delivery(binding, owner)
        };
        assert!(registry.resolve(&routing, impersonation).await.is_err());
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn commissioning_requires_unique_registration_and_the_exact_admitted_route(pool: PgPool) {
    let a = binding(&pool).await;
    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO metadata.assets (
            tenant_id,
            asset_id,
            type_id,
            type_version,
            display_name)
        VALUES (
            'tenant-a',
            'device-b',
            'equipment',
            1,
            'Second device');

        INSERT INTO metadata.communication_devices (
            tenant_id,
            device_asset_id)
        VALUES (
            'tenant-a',
            'device-b');
        " })
    .execute(&pool)
    .await
    .unwrap();
    let ambiguous = sqlx::query(indoc::indoc! { r"
        INSERT INTO metadata.asset_external_identifiers (
            tenant_id,
            asset_id,
            identifier_kind,
            authority,
            identifier_value)
        VALUES (
            'tenant-a',
            'device-b',
            'gateway',
            'lab',
            'gw01')
        " })
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(
        ambiguous.as_database_error().unwrap().constraint(),
        Some("uq_asset_external_identifier")
    );
    let routing = Routing::new(PostgresProtocolRoutingRepository::new(pool));
    let g = grant(&a, "adapter-a", RECEIPT_A);
    let mut issuer = a.fields().clone();
    issuer.authority = ExternalIdentifierAuthority::new("other").unwrap();
    let mut asset = a.fields().clone();
    asset.route.route.device_asset_id = AssetId::new("device-b").unwrap();
    let mut revision = a.fields().clone();
    revision.route.route.revision = 2.try_into().unwrap();
    let mut artifact = a.fields().clone();
    artifact.route.release = ProtocolPackageRelease::new(
        artifact.route.route.tenant_id.clone(),
        artifact.route.release.package().clone(),
        ProtocolArtifactDigest::from_sha256([0xab; 32]),
        artifact.route.release.artifact_size_bytes(),
    );
    for fields in [issuer, asset, revision, artifact] {
        let changed = MqttBinding::try_from(fields).unwrap();
        let mut registry = MqttCommissioning::new("broker-a".into(), vec![]).unwrap();
        assert!(
            registry
                .commission(&routing, vec![changed], vec![g.clone()])
                .await
                .is_err()
        );
        assert!(registry.resolve(&routing, delivery(&a, &g)).await.is_err());
    }
}

async fn committed(
    pool: &PgPool,
    routing: &Routing,
    a: &MqttBinding,
) -> (MqttCommissioning, MqttCandidate) {
    let mut registry = MqttCommissioning::new("broker-a".into(), vec![]).unwrap();
    let g = grant(a, "adapter-a", RECEIPT_A);
    registry
        .commission(routing, vec![a.clone()], vec![g.clone()])
        .await
        .unwrap();
    let candidate = registry.resolve(routing, delivery(a, &g)).await.unwrap();
    let authorized = registry
        .authorize(routing, &candidate, &claim())
        .await
        .unwrap();
    let receipt = PostgresReplayRepository::new(pool.clone())
        .accept_mqtt(authorized.binding(), A, UnixTimeMillis::new(101))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(receipt.id().as_str(), ID_A);
    assert_eq!(
        registry
            .authorize(routing, &candidate, &claim())
            .await
            .unwrap()
            .receipt_topic(),
        RECEIPT_A
    );
    (registry, candidate)
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn revoked_credentials_and_rotated_paths_cannot_recover_the_old_receipt(pool: PgPool) {
    let a = binding(&pool).await;
    let routing = Routing::new(PostgresProtocolRoutingRepository::new(pool.clone()));
    let (mut registry, candidate) = committed(&pool, &routing, &a).await;
    registry.revoke();
    assert!(
        registry
            .authorize(&routing, &candidate, &claim())
            .await
            .is_err()
    );
    let old = grant(&a, "adapter-a", RECEIPT_A);
    assert!(
        registry
            .commission(&routing, vec![a.clone()], vec![old.clone()])
            .await
            .is_err()
    );

    let mut rotated = a.fields().clone();
    rotated.uplink = "fiq/v1/t/ta/c/ca/d/da/g/g2/up".into();
    rotated.principal = "replacement".into();
    rotated.client_id = "gateway-new".into();
    let next = MqttBinding::try_from(rotated).unwrap();
    let new = grant(&next, "adapter-a", "fiq/v1/t/ta/c/ca/d/da/g/g2/receipt");
    registry
        .commission(&routing, vec![next.clone()], vec![new.clone()])
        .await
        .unwrap();
    assert!(
        registry
            .resolve(&routing, delivery(&a, &old))
            .await
            .is_err()
    );
    assert!(
        registry
            .authorize(&routing, &candidate, &claim())
            .await
            .is_err()
    );
    let fresh = registry
        .resolve(&routing, delivery(&next, &new))
        .await
        .unwrap();
    let authorized = registry
        .authorize(&routing, &fresh, &claim())
        .await
        .unwrap();
    assert_eq!(authorized.receipt_topic(), new.receipt);
    assert!(
        PostgresReplayRepository::new(pool.clone())
            .accept_mqtt(authorized.binding(), A, UnixTimeMillis::new(102))
            .await
            .unwrap()
            .is_none()
    );
    complete_once(&pool, &a, A, ID_A, 101).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn suspended_tenant_loses_in_flight_receipt_and_redelivery_authority(pool: PgPool) {
    let a = binding(&pool).await;
    let routing = Routing::new(PostgresProtocolRoutingRepository::new(pool.clone()));
    let (registry, candidate) = committed(&pool, &routing, &a).await;
    sqlx::query("UPDATE metadata.tenants SET is_active = FALSE WHERE tenant_id = 'tenant-a'")
        .execute(&pool)
        .await
        .unwrap();
    let g = grant(&a, "adapter-a", RECEIPT_A);
    assert!(
        registry
            .authorize(&routing, &candidate, &claim())
            .await
            .is_err()
    );
    assert!(registry.resolve(&routing, delivery(&a, &g)).await.is_err());
}

async fn grant_action(pool: &PgPool, action: &str) {
    sqlx::query(indoc::indoc! { r"
        INSERT INTO identity.tenant_action_grants (
            tenant_id,
            actor_id,
            action)
        VALUES (
            'tenant-a',
            'operator-a',
            $1)
        " })
    .bind(action)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn protected_route_retirement_blocks_live_receipts_but_preserves_replay(pool: PgPool) {
    let a = binding(&pool).await;
    let routing = Routing::new(PostgresProtocolRoutingRepository::new(pool.clone()));
    let (registry, candidate) = committed(&pool, &routing, &a).await;
    let route = &a.fields().route.route;
    let access = TenantAuthorizationService::new(PostgresTenantAccessPolicy::new(pool.clone()));
    let actor = || super::support::authenticated_actor("operator-a");
    grant_action(&pool, "metadata.manage").await;
    let metadata = access
        .authorize::<ManageMetadata>(actor().await, route.tenant_id.clone())
        .await
        .unwrap();
    assert_eq!(metadata.tenant_id(), &route.tenant_id);
    assert!(matches!(
        access
            .authorize::<ManageProtocols>(actor().await, route.tenant_id.clone())
            .await,
        Err(TenantAuthorizationError::Denied)
    ));
    grant_action(&pool, "protocol.manage").await;
    let authorization = access
        .authorize::<ManageProtocols>(actor().await, route.tenant_id.clone())
        .await
        .unwrap();
    let retired = routing
        .change(
            authorization,
            route.device_asset_id.clone(),
            route.channel_id.clone(),
            route.revision.get(),
            None,
            UnixTimeMillis::new(102),
        )
        .await
        .unwrap();
    assert!(matches!(retired, ProtocolRouteWrite::Committed(r) if r.selection.is_none()));
    let g = grant(&a, "adapter-a", RECEIPT_A);
    assert!(
        registry
            .authorize(&routing, &candidate, &claim())
            .await
            .is_err()
    );
    assert!(registry.resolve(&routing, delivery(&a, &g)).await.is_err());
    complete_once(&pool, &a, A, ID_A, 101).await;
}
