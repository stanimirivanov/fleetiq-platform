//! Exercise the SQL style sensor through the xtask command.

#![cfg(test)]

use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

const SOURCE: &str = "crates/postgres/src/history/hot_retention.rs";
const OUTSIDE_PILOT: &str = "examples/example/build.rs";

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let root = std::env::temp_dir().join(format!(
            "fleetiq-sql-style-{}-{stamp:?}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "--quiet"])
                .current_dir(&root)
                .status()
                .unwrap()
                .success()
        );
        let fixture = Self(root);
        fixture.write(
            "target/tools/pgformatter/pg_format",
            r#"if ($ARGV[0] eq "--version") {
                print "pg_format version 5.11\n";
            } else {
                while (<STDIN>) { print; }
            }"#,
        );
        fixture.write("harness/sql-style/pg_format.conf", "spaces=4\n");
        fixture
    }

    fn write(&self, path: &str, content: &str) {
        let relative = path;
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
        assert!(
            Command::new("git")
                .args(["add", "--", relative])
                .current_dir(&self.0)
                .status()
                .unwrap()
                .success()
        );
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
        stderr.contains("when inline SQL exceeds one line or 100 characters"),
        "{stderr}"
    );
    assert!(stderr.contains("query_scalar"), "{stderr}");
    assert!(stderr.contains("query_as"), "{stderr}");
}

#[test]
#[cfg(unix)]
fn leaves_an_existing_file_backed_query_at_its_call_site() {
    let fixture = Fixture::new();
    fixture.write(
        SOURCE,
        r#"fn work() {
            sqlx::query(include_str!("hot_retention/archive_evidence.sql"));
        }"#,
    );
    let result = fixture.check();
    assert!(result.status.success(), "{result:?}");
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

#[test]
#[cfg(unix)]
fn accepts_canonical_inline_indoc_sql_and_rejects_bad_spacing() {
    let fixture = Fixture::new();
    fixture.write(
        "target/tools/pgformatter/pg_format",
        r#"if ($ARGV[0] eq "--version") {
            print "pg_format version 5.11\n";
        } else {
            print "SET LOCAL statement_timeout = '2s';\n";
        }"#,
    );
    fixture.write("harness/sql-style/pg_format.conf", "spaces=4\n");
    let source = r##"fn work() {
        sqlx::raw_sql(indoc::indoc! {r#"
            SET LOCAL statement_timeout = '2s';
        "#})
        .execute(&mut *tx)
        .await;
    }"##;

    fixture.write(
        SOURCE,
        r#"fn work() { sqlx::raw_sql("SET LOCAL statement_timeout = '2s';"); }"#,
    );
    let compact = fixture.check();
    assert!(!compact.status.success());
    assert!(
        String::from_utf8_lossy(&compact.stderr)
            .contains("put raw_sql statements in an indoc! multiline block")
    );

    fixture.write(SOURCE, source);
    let result = fixture.check();
    assert!(result.status.success(), "{result:?}");

    fixture.write(SOURCE, &source.replace(" = ", "="));
    let result = fixture.check();
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("raw_sql"), "{stderr}");
    assert!(
        stderr.contains("-SET LOCAL statement_timeout='2s';"),
        "{stderr}"
    );
}

#[test]
#[cfg(unix)]
fn tracks_checked_queries_and_rust_chains_outside_the_pilot() {
    let fixture = Fixture::new();
    fixture.write(SOURCE, "fn retention() {}");
    fixture.write(
        "target/tools/pgformatter/pg_format",
        r#"if ($ARGV[0] eq "--version") {
            print "pg_format version 5.11\n";
        } else {
            while (<STDIN>) { print; }
        }"#,
    );
    fixture.write("harness/sql-style/pg_format.conf", "spaces=4\n");
    let source = r##"async fn validate() {
        let valid: Option<i64> = sqlx::query_scalar!(
            r#"
            SELECT
                j.job_id
            FROM
                history.archive_jobs j
            WHERE
                j.tenant_id = $1
                AND j.job_id = $2
                AND j.generation = $3
                AND j.reservation_id = $4
            FOR UPDATE OF j
            "#,
            tenant,
            job,
            generation,
            reservation
        )
        .fetch_optional(&mut *tx)
        .await?;
    }"##;

    fixture.write(OUTSIDE_PILOT, source);
    let valid = fixture.check();
    assert!(valid.status.success(), "{valid:?}");

    fixture.write(
        OUTSIDE_PILOT,
        &source.replace(
            ".fetch_optional(&mut *tx)\n        .await?",
            ".fetch_optional(&mut *tx).await?",
        ),
    );
    let packed = fixture.check();
    assert!(!packed.status.success());
    let stderr = String::from_utf8_lossy(&packed.stderr);
    assert!(stderr.contains(OUTSIDE_PILOT), "{stderr}");
    assert!(stderr.contains("Rust chain"), "{stderr}");
}

#[test]
#[cfg(unix)]
fn rejects_compressed_sql_in_a_tracked_dynamic_fragment() {
    let fixture = Fixture::new();
    fixture.write(
        "target/tools/pgformatter/pg_format",
        r#"if ($ARGV[0] eq "--version") {
            print "pg_format version 5.11\n";
        } else {
            print 'WHERE job_id = $1', "\n";
        }"#,
    );
    let compressed = r#"const PREDICATE: &str = "where job_id=$1";"#;
    let path = "examples/example/src/main.rs";
    fixture.write(path, compressed);
    let result = fixture.check();
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains(path), "{stderr}");
    assert!(stderr.contains("SQL fragment"), "{stderr}");
    assert!(stderr.contains("+WHERE job_id = $1"), "{stderr}");

    fixture.write(path, r#"const PREDICATE: &str = "WHERE job_id = $1";"#);
    let result = fixture.check();
    assert!(result.status.success(), "{result:?}");
}
