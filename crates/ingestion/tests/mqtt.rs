//! Published v1 identity across transports and hosts.
use fleetiq_domain::{AssetId, TenantId};
use fleetiq_ingestion::mqtt_message_id;

#[test]
fn matches_published_gateway_identity() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let asset = AssetId::new("asset-01").unwrap();
    let key = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
    let id = mqtt_message_id(&tenant, &asset, &key).unwrap();
    assert_eq!(
        id.as_str(),
        "mqtt.v1.872dee54d9b09642cf1ac17b1a11b271c1c20b6e8f830961ada58dffdbd62492"
    );
    assert_ne!(
        id,
        mqtt_message_id(&TenantId::new("tenant-b").unwrap(), &asset, &key).unwrap()
    );
    assert_ne!(
        id,
        mqtt_message_id(&tenant, &AssetId::new("asset-02").unwrap(), &key).unwrap()
    );
}

#[test]
fn boot_identity_matches_the_scoped_event_ring_vector() {
    use fleetiq_ingestion::mqtt::canrover::boot_message_id;
    let tenant = TenantId::new("tenant-a").unwrap();
    let device = AssetId::new("device-a").unwrap();
    let id = boot_message_id(
        &tenant,
        &device,
        "demo",
        "CR1-000017",
        412.try_into().unwrap(),
        1129,
    )
    .unwrap();
    assert_eq!(
        id.as_str(),
        "canrover.v1.6c094f59ecd273908831b74c4184c5a139523c69fc3662906be78fd46f166c96"
    );
}
