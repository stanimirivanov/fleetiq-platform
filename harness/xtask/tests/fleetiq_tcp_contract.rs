//! Check the agreed `FleetIQ` TCP release independently of its bundled verifier.
#![cfg(test)]

use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fmt::Write, fs, path::Path};

fn sha256(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(result, "{byte:02x}").expect("write to string");
    }
    result
}

#[test]
fn rc3_matches_the_reviewed_manifest() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3");
    let manifest = fs::read_to_string(root.join("SHA256SUMS")).expect("rc.3 manifest");
    assert_eq!(
        sha256(manifest.as_bytes()),
        "ba9852ad2c5635bc75555ac798a284919574c4ebf18bd884c6504a7f7146a6ad",
        "FleetIQ and CANRover agreed on this exact manifest"
    );

    let mut expected = BTreeSet::from([root.join("SHA256SUMS")]);
    for line in manifest.lines() {
        let (digest, name) = line.split_once("  ").expect("SHA256SUMS entry");
        let path = root.join(name);
        let bytes = fs::read(&path).expect(name);
        assert_eq!(sha256(&bytes), digest, "{name}");
        assert!(expected.insert(path), "duplicate entry for {name}");
    }

    let mut directories = vec![root];
    while let Some(dir) = directories.pop() {
        for entry in fs::read_dir(dir).expect("release directory") {
            let entry = entry.expect("directory entry");
            let kind = entry.file_type().expect("release file type");
            let path = entry.path();
            if kind.is_dir() {
                directories.push(path);
            } else {
                assert!(
                    kind.is_file() && expected.remove(&path),
                    "unexpected {path:?}"
                );
            }
        }
    }
    assert!(expected.is_empty(), "missing files {expected:?}");
}

#[path = "fleetiq_tcp_contract/companion.rs"]
mod companion;

#[path = "fleetiq_tcp_contract/behavior.rs"]
mod behavior;

#[path = "fleetiq_tcp_contract/security.rs"]
mod security;
