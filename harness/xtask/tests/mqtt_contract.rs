//! Check the frozen publisher examples independently of any MQTT implementation.
#![cfg(test)]

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fmt::Write;

fn examples() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../contracts/mqtt/v1/examples.json"
    );
    let bytes = std::fs::read(path).expect("published MQTT examples");
    assert!(bytes.len() <= 16_384);
    assert_eq!(
        hex(&Sha256::digest(&bytes)),
        "b62f59ec9c6589d5872119479485a3724479453dd4de8b1a6f0a5dcc4ea835cd",
        "frozen v1 examples"
    );
    serde_json::from_slice(&bytes).expect("MQTT examples JSON")
}

fn hex(bytes: &[u8]) -> String {
    let mut result = String::new();
    for byte in bytes {
        write!(result, "{byte:02x}").expect("write to string");
    }
    result
}

#[test]
fn gateway_bytes_and_host_identity_agree() {
    let suite = examples();
    assert_eq!(suite["versions"], json!(["3.1.1", "5.0"]));
    for (name, sample, tail) in [("A", -7_i32, 15), ("B", 8, 15), ("C", -7, 16)] {
        let key = [0_u8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, tail];
        let mut frame = vec![1];
        frame.extend(key);
        frame.extend(b"\x04gw01");
        frame.extend(sample.to_be_bytes());
        let digest = Sha256::digest(&frame);
        let mut receipt = vec![1, 1];
        receipt.extend(key);
        receipt.extend(digest);
        let mut hash = Sha256::new();
        hash.update(b"fleetiq/mqtt/event/v1\0");
        for field in [b"tenant-a".as_slice(), b"asset-01"] {
            hash.update(u32::try_from(field.len()).expect("length").to_be_bytes());
            hash.update(field);
        }
        hash.update(key);
        assert_eq!(
            suite["events"][name],
            json!({
                "key": hex(&key), "payload": hex(&frame), "sha256": hex(&digest),
                "message_id": format!("mqtt.v1.{}", hex(&hash.finalize())),
                "matching_receipt": hex(&receipt), "integer": sample
            }),
            "{name}"
        );
    }
}

// Each row starts with an empty store or A committed at t1. Both states
// can have an outstanding publisher record, including after a lost receipt.
#[test]
fn walks_separate_commit_confirmation_from_spool_deletion() {
    let suite = examples();
    let rows = suite["walks"].as_array().expect("walks");
    let mut names = std::collections::BTreeSet::new();
    for row in rows {
        let name = row["case"].as_str().expect("case");
        assert!(names.insert(name));
        let event = &suite["events"][row["pending"].as_str().expect("pending event")];
        let original = &suite["events"]["A"];
        let prior = row["prior_a"].as_bool().expect("prior acceptance");
        let same_id = prior && event["message_id"] == original["message_id"];
        let conflict = same_id && event["payload"] != original["payload"];
        let fault = row["fault"].as_str().expect("fault");
        let result = match fault {
            "foreign-topic" | "revoked" => "denied",
            "before-puback" | "after-puback" | "cancel" => "offline",
            "unknown-rollback" | "unknown-commit" => "uncertain",
            _ if conflict => "conflict",
            _ if same_id => "duplicate",
            _ => "first",
        };
        let success = matches!(result, "first" | "duplicate");
        let inserted = result == "first" || fault == "unknown-commit";
        let time = if same_id {
            Some("t1")
        } else if inserted {
            Some("t2")
        } else {
            None
        };

        let received = match fault {
            "lost" | "wrong-topic" => None,
            "wrong-key" => Some(&suite["events"]["C"]["matching_receipt"]),
            "wrong-digest" => Some(&suite["events"]["B"]["matching_receipt"]),
            _ => success.then_some(&event["matching_receipt"]),
        };
        assert_eq!(
            row["expect"],
            json!({
                "result": result, "accepted_sets": u8::from(prior) + u8::from(inserted),
                "stored_time": time, "subscriber_success": success,
                "emit": success.then_some(&row["pending"]),
                "keep": received != Some(&event["matching_receipt"])
            }),
            "{name}"
        );
    }
    assert_eq!(names.len(), 16);
}
