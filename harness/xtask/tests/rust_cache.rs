//! Exercise GitHub CLI wiring with an isolated PATH and no real credentials.
#![cfg(unix)]

use std::{env, fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn denied_attempt_names_only_the_requested_pair_and_fixed_diagnostic() {
    let dir = env::temp_dir().join(format!("fleetiq-cache-{}", std::process::id()));
    fs::create_dir(&dir).expect("private fixture directory");
    let gh = dir.join("gh");
    fs::write(
        &gh,
        r#"#!/bin/sh
[ "$#" = 2 ] && [ "$1" = api ] &&
[ "$2" = repos/stanimirivanov/fleetiq-platform/actions/runs/42/attempts/3 ] &&
[ -z "$GH_DEBUG" ] || exit 2
echo private-response
echo 'HTTP 403 private-diagnostic' >&2
exit 1
"#,
    )
    .expect("write fake gh");
    fs::set_permissions(gh, fs::Permissions::from_mode(0o700)).expect("executable");
    let result = Command::new(env!("CARGO_BIN_EXE_fleetiq-xtask"))
        .env_clear()
        .env("PATH", &dir)
        .env("GH_DEBUG", "api")
        .args(["measure-rust-cache", "42/3"])
        .output();
    fs::remove_dir_all(dir).expect("remove fixture");
    let output = result.expect("run xtask");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, b"");
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "verification task failed:\n42/3: GitHub denied access. Check Actions read permission\n"
    );
}
