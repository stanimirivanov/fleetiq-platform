//! Historical producer compatibility at the documented psql pipe boundary.

use std::process::Command;

use sha2::{Digest, Sha256};

#[test]
fn emits_the_reviewed_v1_transaction() {
    let output = Command::new(env!("CARGO_BIN_EXE_fleetiq-xtask"))
        .arg("verify-postgres-runtime-grants")
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    // Captured from the #457 Node producer at e0423add, including both live
    // retention queries, all migration checksums and every command-specific ACL.
    assert_eq!(
        Sha256::digest(output.stdout)
            .iter()
            .fold(String::new(), |mut s, byte| {
                use std::fmt::Write;
                write!(s, "{byte:02x}").unwrap();
                s
            }),
        "9b7fd886012b7affcccefa195cb206b3e2d53ea34e141c9e5d3b0d6fc14eb05d"
    );
}

#[test]
fn rejects_arguments_without_printing_them_or_partial_sql() {
    let output = Command::new(env!("CARGO_BIN_EXE_fleetiq-xtask"))
        .args(["verify-postgres-runtime-grants", "private-target"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(output.stdout, Vec::<u8>::new());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("invalid xtask command or arguments"));
    assert!(!error.contains("private-target"));
}
