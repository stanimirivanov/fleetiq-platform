//! Trusted host checks against independently supplied deployment and broker evidence.
#![cfg(test)]

use fleetiq_domain::{ActorId, AssetId, ExternalIdentifierAuthority, TenantId, UnixTimeMillis};
use fleetiq_ingestion::{
    MqttBinding, MqttBindingFields, PROTOCOL_ADMISSION_POLICY, ProtocolAdmissionWorld,
    ProtocolArtifact, ProtocolChannelId, ProtocolDeviceRoute, ProtocolPackageRelease,
    ProtocolRouteCommand, ProtocolRouteSelection, ProtocolRouteWrite, ProtocolRoutingRepository,
    ProtocolRoutingService, ProtocolSessionRoute, RegisteredIdentityChannel,
    mqtt::{MqttAuthorizationError, MqttCommissioning, MqttDelivery, MqttExclusiveGrant},
};
use fleetiq_protocol_sdk::DeviceIdentityClaim;
use fleetiq_telemetry::{ProtocolPackageId, ProtocolPackageRef, ProtocolPackageVersion};
use std::{future::ready, io};

const TOPIC: &str = "fiq/v1/t/a/c/b/d/c/g/g1/up";
const RECEIPT: &str = "fiq/v1/t/a/c/b/d/c/g/g1/receipt";
struct Routes(Result<Option<ProtocolSessionRoute>, &'static str>);

impl ProtocolRoutingRepository for Routes {
    type Error = io::Error;
    fn find(
        &self,
        _: &TenantId,
        _: &AssetId,
        _: &ProtocolChannelId,
    ) -> impl Future<Output = Result<Option<ProtocolDeviceRoute>, Self::Error>> + Send {
        ready(Ok(None))
    }
    fn change(
        &self,
        _: &ProtocolRouteCommand,
    ) -> impl Future<Output = Result<ProtocolRouteWrite, Self::Error>> + Send {
        ready(Ok(ProtocolRouteWrite::Unavailable))
    }
    fn resolve(
        &self,
        channel: &RegisteredIdentityChannel,
        claim: &DeviceIdentityClaim,
    ) -> impl Future<Output = Result<Option<ProtocolSessionRoute>, Self::Error>> + Send {
        assert_eq!(channel.authority.as_ref().unwrap().as_str(), "issuer");
        assert_eq!((claim.kind(), claim.value()), ("gateway", "gw01"));
        let mut result = self.0.clone().map_err(io::Error::other);
        if let Ok(Some(snapshot)) = &mut result {
            snapshot.route.channel_id = channel.channel_id.clone();
        }
        ready(result)
    }
}

fn mapping() -> MqttBindingFields {
    let tenant = TenantId::new("tenant-a").unwrap();
    let artifact = ProtocolArtifact::new(vec![1]).unwrap();
    let package = ProtocolPackageRef::new(
        ProtocolPackageId::new("gateway").unwrap(),
        ProtocolPackageVersion::new("1").unwrap(),
    );
    let route = ProtocolSessionRoute {
        release: ProtocolPackageRelease::new(
            tenant.clone(),
            package.clone(),
            artifact.digest(),
            artifact.size_bytes(),
        ),
        route: ProtocolDeviceRoute {
            tenant_id: tenant,
            device_asset_id: AssetId::new("device-a").unwrap(),
            channel_id: ProtocolChannelId::new("mqtt-a").unwrap(),
            revision: 1.try_into().unwrap(),
            policy_version: Some(PROTOCOL_ADMISSION_POLICY),
            selection: Some(ProtocolRouteSelection {
                package,
                world: ProtocolAdmissionWorld::Identity,
            }),
            actor_id: ActorId::new("operator").unwrap(),
            recorded_at: UnixTimeMillis::new(1),
        },
    };
    MqttBindingFields {
        route,
        broker: "private".into(),
        principal: "publisher".into(),
        client_id: "device".into(),
        uplink: TOPIC.into(),
        authority: ExternalIdentifierAuthority::new("issuer").unwrap(),
        identifier: "gw01".into(),
    }
}

fn grant() -> MqttExclusiveGrant {
    MqttExclusiveGrant {
        broker: "private".into(),
        principal: "publisher".into(),
        client_id: "device".into(),
        uplink: TOPIC.into(),
        receipt: RECEIPT.into(),
        adapter_principal: "reader".into(),
        adapter_client_id: "adapter".into(),
        active: true,
    }
}

#[tokio::test]
async fn requires_independent_current_exclusive_ownership() {
    let fields = mapping();
    let routing = ProtocolRoutingService::new(Routes(Ok(Some(fields.route.clone()))));
    let binding = MqttBinding::try_from(fields).unwrap();
    let mut registry = MqttCommissioning::new("private".into(), vec![]).unwrap();
    assert!(
        registry
            .commission(&routing, vec![binding.clone()], vec![])
            .await
            .is_err()
    );
    registry
        .commission(&routing, vec![binding], vec![grant()])
        .await
        .unwrap();
}

fn delivery(fields: &MqttBindingFields) -> MqttDelivery<'_> {
    MqttDelivery {
        broker: "private",
        adapter_principal: "reader",
        adapter_client_id: "adapter",
        tenant: &fields.route.route.tenant_id,
        channel: &fields.route.route.channel_id,
        topic: TOPIC,
        qos: 1,
        retained: false,
        has_properties: false,
    }
}

async fn commissioned() -> (
    MqttCommissioning,
    ProtocolRoutingService<Routes>,
    MqttBinding,
) {
    let fields = mapping();
    let routing = ProtocolRoutingService::new(Routes(Ok(Some(fields.route.clone()))));
    let binding = MqttBinding::try_from(fields).unwrap();
    let mut registry = MqttCommissioning::new("private".into(), vec![]).unwrap();
    registry
        .commission(&routing, vec![binding.clone()], vec![grant()])
        .await
        .unwrap();
    (registry, routing, binding)
}

#[tokio::test]
async fn route_failure_is_distinct_from_missing_authorization() {
    let (mut registry, routing, binding) = commissioned().await;
    let good = delivery(binding.fields());
    let candidate = registry.resolve(&routing, good).await.unwrap();
    let claim = DeviceIdentityClaim::new("gateway".into(), "gw01".into()).unwrap();
    let outage = ProtocolRoutingService::new(Routes(Err("secret-storage-detail")));
    let absent = ProtocolRoutingService::new(Routes(Ok(None)));
    let unavailable = registry.resolve(&outage, good).await.unwrap_err();
    let denied = registry.resolve(&absent, good).await.unwrap_err();
    assert_eq!(unavailable, MqttAuthorizationError::Unavailable);
    assert_eq!(denied, MqttAuthorizationError::Denied);
    for (service, expected) in [(&outage, unavailable), (&absent, denied)] {
        assert_eq!(
            registry
                .authorize(service, &candidate, &claim)
                .await
                .unwrap_err(),
            expected
        );
        assert!(!format!("{expected:?} {expected}").contains("secret-storage-detail"));
    }
    assert_eq!(
        registry
            .commission(&outage, vec![binding.clone()], vec![grant()])
            .await,
        Err(unavailable)
    );
    assert!(registry.resolve(&routing, good).await.is_err());
    assert!(
        registry
            .authorize(&routing, &candidate, &claim)
            .await
            .is_err()
    );
    registry
        .commission(&routing, vec![binding.clone()], vec![grant()])
        .await
        .unwrap();
    assert!(
        registry
            .authorize(&routing, &candidate, &claim)
            .await
            .is_err()
    );
    registry.resolve(&routing, good).await.unwrap();
    assert_eq!(
        registry
            .commission(&absent, vec![binding.clone()], vec![grant()])
            .await,
        Err(denied)
    );
    assert!(registry.resolve(&routing, good).await.is_err());
    assert_eq!(
        registry
            .commission(&routing, vec![binding], vec![grant()])
            .await,
        Err(denied)
    );
}

#[tokio::test]
async fn revocation_during_an_outage_retires_the_suspended_path() {
    let (mut registry, routing, binding) = commissioned().await;
    let outage = ProtocolRoutingService::new(Routes(Err("secret-storage-detail")));
    assert_eq!(
        registry
            .commission(&outage, vec![binding.clone()], vec![grant()])
            .await,
        Err(MqttAuthorizationError::Unavailable)
    );
    registry.revoke();
    assert_eq!(
        registry
            .commission(&routing, vec![binding], vec![grant()])
            .await,
        Err(MqttAuthorizationError::Denied)
    );
}

#[tokio::test]
async fn rejects_untrusted_delivery_scope_and_properties() {
    let (registry, routing, binding) = commissioned().await;
    let fields = binding.fields();
    let good = delivery(fields);
    let tenant = TenantId::new("other").unwrap();
    let channel = ProtocolChannelId::new("other").unwrap();
    for bad in [
        MqttDelivery {
            broker: "other",
            ..good
        },
        MqttDelivery {
            adapter_principal: "publisher",
            ..good
        },
        MqttDelivery {
            adapter_client_id: "device",
            ..good
        },
        MqttDelivery {
            tenant: &tenant,
            ..good
        },
        MqttDelivery {
            channel: &channel,
            ..good
        },
        MqttDelivery {
            topic: RECEIPT,
            ..good
        },
        MqttDelivery {
            topic: "fiq/v1/t/a/c/b/d/c/g/+/up",
            ..good
        },
        MqttDelivery { qos: 0, ..good },
        MqttDelivery { qos: 2, ..good },
        MqttDelivery {
            has_properties: true,
            ..good
        },
        MqttDelivery {
            retained: true,
            ..good
        },
    ] {
        assert!(registry.resolve(&routing, bad).await.is_err());
    }
}

#[tokio::test]
async fn only_current_scoped_deliveries_with_exact_claims_can_route_receipts() {
    let (mut registry, routing, binding) = commissioned().await;
    let fields = binding.fields().clone();
    let good = delivery(&fields);
    let candidate = registry.resolve(&routing, good).await.unwrap();
    assert_eq!(candidate.binding().fields(), &fields);
    for (kind, value) in [("serial", "gw01"), ("gateway", "gw02")] {
        let bad = DeviceIdentityClaim::new(kind.into(), value.into()).unwrap();
        assert!(
            registry
                .authorize(&routing, &candidate, &bad)
                .await
                .is_err()
        );
    }
    let claim = DeviceIdentityClaim::new("gateway".into(), "gw01".into()).unwrap();
    let permit = registry
        .authorize(&routing, &candidate, &claim)
        .await
        .unwrap();
    assert_eq!(permit.binding().fields(), &fields);
    assert_eq!(permit.receipt_topic(), RECEIPT);
    let diagnostics = format!(
        "{good:?} {registry:?} {candidate:?} {permit:?} {:?}",
        grant()
    );
    for secret in [
        "publisher",
        "private",
        "adapter",
        "reader",
        "gw01",
        "tenant-a",
        "issuer",
        TOPIC,
        RECEIPT,
    ] {
        assert!(!diagnostics.contains(secret));
    }
    registry
        .commission(&routing, vec![binding], vec![grant()])
        .await
        .unwrap();
    assert!(
        registry
            .authorize(&routing, &candidate, &claim)
            .await
            .is_err()
    );
    let fresh = registry.resolve(&routing, good).await.unwrap();
    registry.revoke();
    assert!(registry.authorize(&routing, &fresh, &claim).await.is_err());
    assert!(registry.resolve(&routing, good).await.is_err());
}

fn conflicting_grants(
    a: &MqttBindingFields,
    second: &MqttExclusiveGrant,
) -> [MqttExclusiveGrant; 9] {
    [
        MqttExclusiveGrant {
            principal: a.principal.clone(),
            ..second.clone()
        },
        MqttExclusiveGrant {
            client_id: a.client_id.clone(),
            ..second.clone()
        },
        MqttExclusiveGrant {
            adapter_principal: "reader".into(),
            ..second.clone()
        },
        MqttExclusiveGrant {
            adapter_client_id: "adapter".into(),
            ..second.clone()
        },
        MqttExclusiveGrant {
            adapter_principal: a.principal.clone(),
            ..second.clone()
        },
        MqttExclusiveGrant {
            adapter_client_id: a.client_id.clone(),
            ..second.clone()
        },
        MqttExclusiveGrant {
            adapter_principal: String::new(),
            ..second.clone()
        },
        MqttExclusiveGrant {
            adapter_client_id: "bad\n".into(),
            ..second.clone()
        },
        MqttExclusiveGrant {
            uplink: TOPIC.into(),
            ..second.clone()
        },
    ]
}

#[tokio::test]
async fn verifies_the_entire_broker_before_selecting_an_adapter() {
    let a = mapping();
    let routing = ProtocolRoutingService::new(Routes(Ok(Some(a.route.clone()))));
    let mut b = a.clone();
    b.route.route.channel_id = ProtocolChannelId::new("other").unwrap();
    b.uplink = "fiq/v1/t/a/c/z/d/c/g/g1/up".into();
    b.principal = "other-publisher".into();
    b.client_id = "other-device".into();
    let second = MqttExclusiveGrant {
        uplink: b.uplink.clone(),
        receipt: "fiq/v1/t/a/c/z/d/c/g/g1/receipt".into(),
        principal: b.principal.clone(),
        client_id: b.client_id.clone(),
        adapter_principal: "other-reader".into(),
        adapter_client_id: "other-adapter".into(),
        ..grant()
    };
    let mut registry = MqttCommissioning::new("private".into(), vec![]).unwrap();
    let bindings = |b| {
        vec![
            MqttBinding::try_from(a.clone()).unwrap(),
            MqttBinding::try_from(b).unwrap(),
        ]
    };
    registry
        .commission(&routing, bindings(b.clone()), vec![second.clone(), grant()])
        .await
        .unwrap();
    let mut same_channel = b.clone();
    same_channel.route.route.channel_id = a.route.route.channel_id.clone();
    let mut pristine = MqttCommissioning::new("private".into(), vec![]).unwrap();
    assert!(
        pristine
            .commission(
                &routing,
                bindings(same_channel.clone()),
                vec![grant(), second.clone()]
            )
            .await
            .is_err()
    );
    assert!(
        registry
            .commission(
                &routing,
                bindings(same_channel),
                vec![grant(), second.clone()]
            )
            .await
            .is_err()
    );
    assert!(registry.resolve(&routing, delivery(&a)).await.is_err());
    for bad in conflicting_grants(&a, &second) {
        let mut registry = MqttCommissioning::new("private".into(), vec![]).unwrap();
        let other = MqttBindingFields {
            principal: bad.principal.clone(),
            client_id: bad.client_id.clone(),
            ..b.clone()
        };
        assert!(
            registry
                .commission(&routing, bindings(other), vec![grant(), bad])
                .await
                .is_err()
        );
        assert!(registry.resolve(&routing, delivery(&a)).await.is_err());
    }
}

#[tokio::test]
async fn withdrawn_or_divergent_broker_evidence_disables_the_mapping() {
    let a = mapping();
    let routing = ProtocolRoutingService::new(Routes(Ok(Some(a.route.clone()))));
    let binding = MqttBinding::try_from(a.clone()).unwrap();
    for bad in [
        MqttExclusiveGrant {
            active: false,
            ..grant()
        },
        MqttExclusiveGrant {
            broker: "other".into(),
            ..grant()
        },
        MqttExclusiveGrant {
            principal: "other".into(),
            ..grant()
        },
        MqttExclusiveGrant {
            client_id: "other".into(),
            ..grant()
        },
        MqttExclusiveGrant {
            receipt: "fiq/v1/t/a/c/b/d/c/g/g2/receipt".into(),
            ..grant()
        },
        MqttExclusiveGrant {
            uplink: "fiq/v1/t/a/c/b/d/c/g/#".into(),
            ..grant()
        },
    ] {
        let mut registry = MqttCommissioning::new("private".into(), vec![]).unwrap();
        registry
            .commission(&routing, vec![binding.clone()], vec![grant()])
            .await
            .unwrap();
        assert!(
            registry
                .commission(&routing, vec![binding.clone()], vec![bad.clone()])
                .await
                .is_err()
        );
        assert!(registry.resolve(&routing, delivery(&a)).await.is_err());
        let mut fresh = MqttCommissioning::new("private".into(), vec![]).unwrap();
        assert!(
            fresh
                .commission(&routing, vec![binding.clone()], vec![bad])
                .await
                .is_err()
        );
    }
    let mut restarted = MqttCommissioning::new("private".into(), vec![TOPIC.into()]).unwrap();
    assert!(
        restarted
            .commission(&routing, vec![binding], vec![grant()])
            .await
            .is_err()
    );
}

#[tokio::test]
async fn matching_replacement_grants_cannot_reassign_an_existing_path() {
    let a = mapping();
    let routing = ProtocolRoutingService::new(Routes(Ok(Some(a.route.clone()))));
    let mut registry = MqttCommissioning::new("private".into(), vec![]).unwrap();
    registry
        .commission(
            &routing,
            vec![MqttBinding::try_from(a.clone()).unwrap()],
            vec![grant()],
        )
        .await
        .unwrap();
    let replacement = MqttExclusiveGrant {
        principal: "replacement".into(),
        client_id: "new".into(),
        ..grant()
    };
    let binding = MqttBinding::try_from(MqttBindingFields {
        principal: replacement.principal.clone(),
        client_id: replacement.client_id.clone(),
        ..a.clone()
    })
    .unwrap();
    assert!(
        registry
            .commission(&routing, vec![binding], vec![replacement])
            .await
            .is_err()
    );
    assert!(registry.resolve(&routing, delivery(&a)).await.is_err());
}
