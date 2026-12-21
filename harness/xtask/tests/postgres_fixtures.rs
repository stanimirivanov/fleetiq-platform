//! Exercise the opt-in PostgreSQL measurement command at its process boundary.

#![cfg(test)]

use std::process::Command;

const XTASK: &str = env!("CARGO_BIN_EXE_fleetiq-xtask");

#[test]
fn rejects_other_database_targets_without_disclosing_them() {
    let output = Command::new(XTASK)
        .arg("measure-postgres-fixtures")
        .env("DATABASE_URL", "postgres://private.example/fleetiq")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(output.stdout, Vec::<u8>::new());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("disposable local Compose database"));
    assert!(!error.contains("private.example"));
}

#[cfg(unix)]
#[test]
fn emits_five_pairs_only_from_complete_successful_workers() {
    use std::{env, fs, os::unix::fs::PermissionsExt, process};

    let dir = env::temp_dir().join(format!("fleetiq-probe-{}", process::id()));
    fs::create_dir(&dir).unwrap();
    let cargo = dir.join("cargo");
    fs::write(
        &cargo,
        r#"#!/bin/sh
set -eu
test "$PGHOSTADDR" = 127.0.0.1
test "$SQLX_OFFLINE" = true
for expected in test --locked --all-features -p fleetiq-postgres -p fleetiq-server \
    --test tenant_catalog --test health -- --ignored --exact measure_fixture_phases \
    --nocapture --quiet
do
    test "$1" = "$expected"
    shift
done
test "$#" -eq 0
echo 'running 1 test'
echo 'fixture,probe_tenant_catalog,1,2,3,4,5'
case "$CASE" in
    missing) exit 0 ;;
    duplicate) echo 'fixture,probe_tenant_catalog,1,2,3,4,5' ;;
    malformed) echo 'fixture,probe_health,1,2,3,4,bad' ;;
    *) echo 'fixture,probe_health,6,7,8,9,10' ;;
esac
test "$CASE" != failure
"#,
    )
    .unwrap();
    fs::set_permissions(cargo, fs::Permissions::from_mode(0o700)).unwrap();
    let run = |case: &str| {
        Command::new(XTASK)
            .arg("measure-postgres-fixtures")
            .env(
                "DATABASE_URL",
                "postgres://fleetiq:fleetiq-local-only@127.0.0.1:55432/fleetiq",
            )
            .env("PGHOSTADDR", "192.0.2.1")
            .env("PATH", &dir)
            .env("CASE", case)
            .output()
            .unwrap()
    };
    let output = run("success");
    assert!(output.status.success());
    let rows = "fixture,probe_tenant_catalog,1,2,3,4,5\nfixture,probe_health,6,7,8,9,10\n";
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!(
            "sample,target,create_us,migrate_us,setup_us,body_us,cleanup_us\n{}",
            rows.repeat(5)
        )
    );
    for case in ["missing", "duplicate", "malformed", "failure"] {
        let output = run(case);
        assert!(!output.status.success(), "{case}");
        assert!(
            !String::from_utf8(output.stdout)
                .unwrap()
                .contains("fixture,")
        );
    }
    fs::remove_dir_all(dir).unwrap();
}
