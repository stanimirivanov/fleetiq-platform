//! Ensure the opt-in boundary fails closed without disclosing configuration.
use std::process::Command;

#[test]
fn rejects_missing_or_unreadable_private_configuration_before_network_access() {
    for config in [
        None,
        Some("relative-secret"),
        Some("/absent/private-secret"),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_fleetiq-server"));
        command
            .env_clear()
            .env("DATABASE_URL", "private-db")
            .arg("ingest-mqtt");
        if let Some(path) = config {
            command.env("FLEETIQ_MQTT_CONFIG", path);
        }
        let output = command.output().unwrap();
        assert!(!output.status.success());
        assert_eq!(output.stdout, b"");
        assert_eq!(output.stderr, b"MQTT Configuration\n");
    }
}

#[test]
fn rejects_untrusted_deployment_files_and_grants_before_connecting() {
    use serde_json::json;
    let path = std::env::temp_dir().join(format!("mqtt-command-{}.json", std::process::id()));
    let mut config = json!({
        "host":"localhost", "port":8883, "session_dir":"/session",
        "ca_file":"relative", "certificate_file":"/client", "private_key_file":"/key",
        "broker":"broker-a", "adapter_principal":"reader", "adapter_client_id":"adapter",
        "retired_uplinks":[],
        "mapping":{
            "principal":"writer","client_id":"gateway","uplink":"fiq/v1/t/a/c/b/d/c/g/d/up",
            "tenant_id":"tenant-a","asset_id":"asset-a","channel_id":"channel",
            "authority":"issuer","identifier":"gw01","route_revision":1,
            "package_id":"synthetic.mqtt-gateway","package_version":"1",
            "digest":"a".repeat(64),"world":"identity-v1","policy_version":1
        },
        "grant":{
            "broker":"broker-a","adapter_principal":"reader","adapter_client_id":"adapter",
            "principal":"writer","client_id":"gateway","uplink":"fiq/v1/t/a/c/b/d/c/g/d/up",
            "receipt":"fiq/v1/t/a/c/b/d/c/g/d/receipt","active":true
        }
    });
    let check = |bytes: &[u8]| {
        use std::io::Write;
        let mut file = std::fs::File::create_new(&path).unwrap();
        file.write_all(bytes).unwrap();
        drop(file);
        let output = Command::new(env!("CARGO_BIN_EXE_fleetiq-server"))
            .env_clear()
            .env("DATABASE_URL", "private-db")
            .env("FLEETIQ_MQTT_CONFIG", &path)
            .arg("ingest-mqtt")
            .output()
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(!output.status.success());
        assert_eq!(output.stdout, b"");
        assert_eq!(output.stderr, b"MQTT Configuration\n");
    };
    check(config.to_string().as_bytes());
    config["ca_file"] = json!("/ca");
    config["grant"]["active"] = json!(false);
    check(config.to_string().as_bytes());
    config["grant"]["active"] = json!(true);
    config["mapping"]["response_topic"] = json!("foreign");
    check(config.to_string().as_bytes());
    check(&vec![b'x'; 65_537]);
}
