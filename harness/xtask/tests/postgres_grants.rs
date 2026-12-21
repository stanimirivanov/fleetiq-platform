//! Historical producer compatibility at the documented psql pipe boundary.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use sha2::{Digest, Sha256};

const MANIFEST: &str = "contracts/postgresql/runtime-grants.v1.json";
const RETENTION: &str = "crates/postgres/src/history/retention";

#[test]
fn emits_the_reviewed_v1_transaction() {
    let (root, mut command) = fixture("output").unwrap();
    let newer = root.join("migrations/0060_forward.sql");
    fs::write(&newer, "SELECT 1;").unwrap();
    assert!(
        rejection(&mut command)
            .unwrap()
            .contains("migration head version mismatch")
    );
    fs::remove_file(newer).unwrap();
    let output = command.output().unwrap();
    fs::remove_dir_all(&root).unwrap();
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

fn rejection(command: &mut Command) -> Result<String, Box<dyn std::error::Error>> {
    let output = command.output()?;
    assert!(!output.status.success());
    assert_eq!(output.stdout, Vec::<u8>::new());
    let error = String::from_utf8(output.stderr)?;
    assert!(error.contains("reviewed 0059 checkout"), "{error}");
    Ok(error)
}

fn fixture(case: &str) -> Result<(PathBuf, Command), Box<dyn std::error::Error>> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = std::env::temp_dir().join(format!("fleetiq-grants-{case}-{}", std::process::id()));
    fs::create_dir(&root)?;
    let migrations = root.join("migrations");
    fs::create_dir(&migrations)?;
    for entry in fs::read_dir(source.join("migrations"))? {
        let entry = entry?;
        let name = entry.file_name();
        let (version, _) = name
            .to_str()
            .ok_or("invalid migration filename")?
            .split_once('_')
            .ok_or("missing migration version")?;
        if version.parse::<i64>()? > 59 {
            continue;
        }
        fs::copy(entry.path(), migrations.join(name))?;
    }
    fs::create_dir_all(root.join("contracts/postgresql"))?;
    fs::create_dir_all(root.join(RETENTION))?;
    for path in [
        MANIFEST,
        "contracts/postgresql/runtime-grants-check.sql",
        &format!("{RETENTION}/context.sql"),
        &format!("{RETENTION}/candidates.sql"),
    ] {
        fs::copy(source.join(path), root.join(path))?;
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_fleetiq-xtask"));
    command
        .current_dir(&root)
        .arg("verify-postgres-runtime-grants");
    Ok((root, command))
}

#[test]
fn rejects_changes_to_the_reviewed_contract_and_chain() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (root, mut command) = fixture("changes").unwrap();
    assert!(command.output().unwrap().status.success());
    let migrations = root.join("migrations");
    let file = root.join(MANIFEST);
    let valid = fs::read_to_string(&file).unwrap();
    let changed = "differs from the reviewed v1 commands and permissions";
    let common = "unsupported grant contract or common privileges";
    let data = "Data at line";
    for (before, after, reason) in [
        ("serve --check-schema", "serve", changed),
        ("ingest-tcp", "unexpected-worker", changed),
        ("analytics-worker", "analytics-worker; COMMIT", changed),
        ("schemas\": [", "schemas\": [\"public; COMMIT\",", changed),
        ("runtime_lock_guard", "tenant_id; COMMIT", changed),
        (
            "analytics.alert_rules",
            "analytics.alert_rules; COMMIT",
            changed,
        ),
        ("public._sqlx_migrations", "public.other_table", common),
        ("runtime_lock_guard", "tenant_id", changed),
        (
            "projection.project_next()",
            "projection.project_next(text);",
            changed,
        ),
        (
            "analytics-worker\": {",
            "analytics-worker\": {}, \"analytics-worker\": {",
            data,
        ),
        ("postgresMajor\": 18", "postgresMajor\": 17", common),
        ("CONNECT", "TEMP", common),
        ("\"select\": [", "\"unknown\": [", data),
    ] {
        let invalid = valid.replacen(before, after, 1);
        assert_ne!(valid, invalid);
        fs::write(&file, invalid).unwrap();
        let error = rejection(&mut command).unwrap();
        assert!(
            error.contains(MANIFEST) && error.contains(reason),
            "{before}: {error}"
        );
        assert!(!error.contains("COMMIT"));
    }
    fs::write(&file, "{\n  ! COMMIT").unwrap();
    let error = rejection(&mut command).unwrap();
    assert!(error.contains("Syntax at line 2, column 3"), "{error}");
    assert!(!error.contains("COMMIT"));
    fs::write(&file, valid).unwrap();
    let probe = root.join("contracts/postgresql/runtime-grants-check.sql");
    fs::write(&probe, "COMMIT;").unwrap();
    assert!(rejection(&mut command).unwrap().contains("SQL probes"));
    fs::copy(
        source.join("contracts/postgresql/runtime-grants-check.sql"),
        &probe,
    )
    .unwrap();
    let first = migrations.join("0001_metadata_foundation.sql");
    let duplicate = migrations.join("0001_duplicate.sql");
    fs::copy(&first, &duplicate).unwrap();
    assert!(
        rejection(&mut command)
            .unwrap()
            .contains("share numeric version")
    );
    fs::remove_file(duplicate).unwrap();
    fs::remove_file(&first).unwrap();
    assert!(rejection(&mut command).unwrap().contains("migration chain"));
    fs::copy(
        source.join("migrations/0001_metadata_foundation.sql"),
        first,
    )
    .unwrap();
    let head = migrations.join("0059_runtime_row_lock_privileges.sql");
    fs::write(&head, "-- changed").unwrap();
    assert!(
        rejection(&mut command)
            .unwrap()
            .contains("head checksum mismatch")
    );
    fs::remove_file(&head).unwrap();
    assert!(
        rejection(&mut command)
            .unwrap()
            .contains("head version mismatch")
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            source.join("migrations/0059_runtime_row_lock_privileges.sql"),
            &head,
        )
        .unwrap();
        assert!(rejection(&mut command).unwrap().contains("symlink"));
    }
    fs::remove_dir_all(root).unwrap();
}
