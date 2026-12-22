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
