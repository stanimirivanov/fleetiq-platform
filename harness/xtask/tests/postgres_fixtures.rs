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

#[cfg(unix)]
#[test]
fn template_pilot_rejects_non_disposable_targets_before_building() {
    for fault in [false, true] {
        let mut command = Command::new(XTASK);
        command.arg("pilot-postgres-templates");
        if fault {
            command.arg("--fail-fixture");
        }
        let output = command
            .env("DATABASE_URL", "postgres://private.example/fleetiq")
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert_eq!(output.stdout, Vec::<u8>::new());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("disposable local Compose database"));
        assert!(!error.contains("private.example"));
    }
}

#[cfg(unix)]
#[test]
fn template_pilot_cleans_up_only_acknowledged_databases_on_failure_or_interrupt() {
    use std::{env, fs, process};

    let dir = env::temp_dir().join(format!("fleetiq-pilot-{}", process::id()));
    fs::create_dir(&dir).unwrap();
    install_pilot_tools(&dir);
    for (case, status, count, diagnostic) in [
        ("cancel", 143, 1, "cancelled"),
        ("stalled", 143, 1, "cancelled"),
        ("dump", 143, 2, "cancelled"),
        ("collision", 1, 0, "psql failed"),
        ("missing", 1, 1, "missing pilot test"),
        ("drift", 1, 2, "template differs"),
        ("duplicate", 1, 4, "23505 duplicate tenant-z"),
    ] {
        let log = dir.join(case);
        let mut command = Command::new(XTASK);
        command.arg("pilot-postgres-templates");
        if case == "duplicate" {
            command.arg("--fail-fixture");
        }
        let output = command
            .env(
                "DATABASE_URL",
                "postgres://fleetiq:fleetiq-local-only@127.0.0.1:55432/fleetiq",
            )
            .env("PGHOSTADDR", "192.0.2.1")
            .env("PGSERVICE", "foreign")
            .env("PATH", &dir)
            .env("LOG", &log)
            .env("CASE", case)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(status), "{case}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(diagnostic),
            "{case}: {output:?}"
        );
        let sql = fs::read_to_string(log).unwrap();
        if case == "collision" {
            assert_eq!(sql.lines().count(), 1);
            assert!(sql.starts_with("CREATE DATABASE pilot_"));
            continue;
        }
        let names: Vec<_> = sql
            .lines()
            .filter_map(|line| line.strip_prefix("CREATE DATABASE "))
            .map(|line| line.split_once(" TEMPLATE ").unwrap().0)
            .collect();
        assert_eq!(names.len(), count);
        assert_eq!(sql.lines().count(), count * 3);
        for name in names {
            assert!(name.starts_with("pilot_"));
            assert!(sql.contains(&format!(
                "DROP DATABASE {name}\nSELECT datname FROM pg_database WHERE datname = '{name}'\n"
            )));
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
fn install_pilot_tools(dir: &std::path::Path) {
    use std::{fs, os::unix::fs::PermissionsExt};

    let script = |name: &str, body: &str| {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    };
    script(
        "cargo",
        r#"
test "$SQLX_OFFLINE" = true
for name in health tenant_catalog; do
    echo "{\"target\":{\"name\":\"$name\",\"kind\":[\"test\"]},\"executable\":\"worker\"}"
done
"#,
    );
    script(
        "psql",
        r#"
test "$PGHOSTADDR" = 127.0.0.1
test "$PGHOST" = 127.0.0.1
test "$PGPORT" = 55432
test -z "${PGSERVICE-}"
for statement; do :; done
case "$statement" in
    "CREATE DATABASE "*)
        echo "$statement" >> "$LOG"
        case "$CASE" in
            collision) exit 1 ;;
            cancel) kill -TERM "$PPID" ;;
        esac ;;
    "DROP DATABASE "*|"SELECT datname FROM pg_database "*)
        if test -f "$LOG.pid"; then
            read -r pid < "$LOG.pid"
            if kill -0 "$pid" 2>/dev/null; then exit 3; fi
        fi
        echo "$statement" >> "$LOG" ;;
    *"INSERT INTO metadata.tenants"*) echo seeded > "$LOG.seed" ;;
    *"SELECT version,"*) echo catalog ;;
    *) exit 2 ;;
esac
"#,
    );
    script(
        "worker",
        r#"
test "$1" = --ignored
test "$2" = --exact
test "$PGHOSTADDR" = 127.0.0.1
if test "$CASE" = stalled; then
    echo "$$" > "$LOG.pid"
    kill -TERM "$PPID"
    /bin/sleep 2
    echo "stalled worker escaped" >> "$LOG"
fi
if test "$CASE" = missing; then exit 0; fi
if test "$3" = pilot_fixture && test -f "$LOG.seed"; then
    echo '23505 duplicate tenant-z'
    exit 101
fi
echo "test $3 ... ok"
"#,
    );
    script(
        "pg_dump",
        r#"
if test "$CASE" = dump; then
    echo "$$" > "$LOG.pid"
    kill -TERM "$PPID"
    /bin/sleep 2
    echo "stalled dump escaped" >> "$LOG"
fi
if test "$CASE" = drift && test -f "$LOG.dump"; then echo altered; fi
echo baseline > "$LOG.dump"
echo dump
"#,
    );
}
