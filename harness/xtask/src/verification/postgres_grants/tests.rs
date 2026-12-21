use std::{fs, path::Path};

use super::{MANIFEST, RETENTION, transaction};

#[test]
fn rejects_changes_to_the_reviewed_contract_and_chain() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let root = std::env::temp_dir().join(format!("fleetiq-grants-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let migrations = root.join("migrations");
    fs::create_dir(&migrations).unwrap();
    for entry in fs::read_dir(source.join("migrations")).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), migrations.join(entry.file_name())).unwrap();
    }
    fs::create_dir_all(root.join("contracts/postgresql")).unwrap();
    fs::create_dir_all(root.join(RETENTION)).unwrap();
    for path in [
        MANIFEST,
        "contracts/postgresql/runtime-grants-check.sql",
        &format!("{RETENTION}/context.sql"),
        &format!("{RETENTION}/candidates.sql"),
    ] {
        fs::copy(source.join(path), root.join(path)).unwrap();
    }
    assert!(transaction(&root).is_ok());
    let file = root.join(MANIFEST);
    let valid = fs::read_to_string(&file).unwrap();
    for (before, after) in [
        ("serve --check-schema", "serve"),
        ("ingest-tcp", "unexpected-worker"),
        ("analytics-worker", "analytics-worker; COMMIT"),
        ("schemas\": [", "schemas\": [\"public; COMMIT\","),
        ("runtime_lock_guard", "tenant_id; COMMIT"),
        ("analytics.alert_rules", "analytics.alert_rules; COMMIT"),
        ("public._sqlx_migrations", "public.other_table"),
        ("runtime_lock_guard", "tenant_id"),
        (
            "projection.project_next()",
            "projection.project_next(text);",
        ),
        (
            "analytics-worker\": {",
            "analytics-worker\": {}, \"analytics-worker\": {",
        ),
        ("postgresMajor\": 18", "postgresMajor\": 17"),
        ("CONNECT", "TEMP"),
        ("select\": [", "unknown\": ["),
    ] {
        let invalid = valid.replacen(before, after, 1);
        assert_ne!(valid, invalid);
        fs::write(&file, invalid).unwrap();
        assert!(
            transaction(&root).unwrap_err().contains("grant"),
            "{before}"
        );
    }
    fs::write(&file, valid).unwrap();
    let probe = root.join("contracts/postgresql/runtime-grants-check.sql");
    fs::write(&probe, "COMMIT;").unwrap();
    assert!(transaction(&root).unwrap_err().contains("transaction"));
    fs::copy(
        source.join("contracts/postgresql/runtime-grants-check.sql"),
        &probe,
    )
    .unwrap();
    let first = migrations.join("0001_metadata_foundation.sql");
    let duplicate = migrations.join("0001_duplicate.sql");
    fs::copy(&first, &duplicate).unwrap();
    assert!(
        transaction(&root)
            .unwrap_err()
            .contains("share numeric version")
    );
    fs::remove_file(duplicate).unwrap();
    fs::remove_file(&first).unwrap();
    assert!(transaction(&root).unwrap_err().contains("migration chain"));
    fs::copy(
        source.join("migrations/0001_metadata_foundation.sql"),
        first,
    )
    .unwrap();
    let head = migrations.join("0059_runtime_row_lock_privileges.sql");
    fs::write(&head, "-- changed").unwrap();
    assert!(transaction(&root).unwrap_err().contains("checksum"));
    fs::remove_file(&head).unwrap();
    assert!(transaction(&root).unwrap_err().contains("head"));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            source.join("migrations/0059_runtime_row_lock_privileges.sql"),
            &head,
        )
        .unwrap();
        assert!(transaction(&root).unwrap_err().contains("symlink"));
    }
    fs::remove_dir_all(root).unwrap();
}
