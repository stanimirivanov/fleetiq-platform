//! Exercise the SQL style sensor through the xtask command.

#![cfg(test)]

use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

const SOURCE: &str = "crates/postgres/src/history/hot_retention.rs";
#[cfg(unix)]
const QUERY: &str = "crates/postgres/src/history/hot_retention/archive_evidence.sql";

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let root = std::env::temp_dir().join(format!(
            "fleetiq-sql-style-{}-{stamp:?}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn check(&self) -> Output {
        Command::new(env!("CARGO_BIN_EXE_fleetiq-xtask"))
            .arg("sql-style")
            .current_dir(&self.0)
            .output()
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn rejects_long_and_multiline_inline_queries() {
    let fixture = Fixture::new();
    let long = format!("SELECT '{}'", "a".repeat(100));
    fixture.write(
        SOURCE,
        &format!(
            "fn work() {{ sqlx::query_scalar({long:?}); sqlx::query_as!(Row, \"SELECT\\n1\"); }}"
        ),
    );
    let result = fixture.check();
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains(SOURCE), "{stderr}");
    assert!(
        stderr.contains("inline SQL must fit on one line"),
        "{stderr}"
    );
    assert!(stderr.contains("query_scalar"), "{stderr}");
    assert!(stderr.contains("query_as"), "{stderr}");
}

#[test]
#[cfg(unix)]
fn rejects_layout_drift_in_referenced_sql_and_accepts_the_fixed_file() {
    let fixture = Fixture::new();
    fixture.write(
        SOURCE,
        r#"fn work() {
            sqlx::query(include_str!("hot_retention/archive_evidence.sql"));
            sqlx::query!("SELECT history.retention_blocked($1, $2, $3)");
        }"#,
    );
    let canonical = "SELECT\n    $1::bigint\n";
    fixture.write(
        "target/tools/pgformatter/pg_format",
        r#"if ($ARGV[0] eq "--version") {
            print "pg_format version 5.11\n";
        } else {
            print "SELECT\n    \$1::bigint\n";
        }"#,
    );
    fixture.write("harness/sql-style/pg_format.conf", "spaces=4\n");
    fixture.write(QUERY, "select $1::bigint\n");

    let result = fixture.check();
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains(QUERY), "{stderr}");
    assert!(stderr.contains("-select $1::bigint"), "{stderr}");
    assert!(stderr.contains("+SELECT"), "{stderr}");
    assert_eq!(
        fs::read_to_string(fixture.0.join(QUERY)).unwrap(),
        "select $1::bigint\n"
    );

    fixture.write(QUERY, canonical);
    let result = fixture.check();
    assert!(result.status.success(), "{result:?}");
}

#[test]
#[cfg(unix)]
fn rejects_a_checked_query_that_points_outside_the_pilot() {
    let fixture = Fixture::new();
    fixture.write(
        SOURCE,
        r#"fn work() {
            sqlx::query_file_as!(Row, "src/history/other.sql");
        }"#,
    );
    let result = fixture.check();
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("query_file_as"), "{stderr}");
    assert!(stderr.contains("SQL file must be colocated"), "{stderr}");
}

#[test]
#[cfg(unix)]
fn rejects_an_unpinned_formatter() {
    let fixture = Fixture::new();
    fixture.write(SOURCE, r#"fn work() { sqlx::query("SELECT 1"); }"#);
    fixture.write(
        "target/tools/pgformatter/pg_format",
        r#"print "pg_format version 5.10\n";"#,
    );
    let result = fixture.check();
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("pgFormatter 5.11 is required"), "{stderr}");
}
