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
        self.track(relative);
    }

    fn track(&self, relative: &str) {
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
        self.xtask("sql-style").output().unwrap()
    }

    fn xtask(&self, task: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_fleetiq-xtask"));
        command.arg(task).current_dir(&self.0);
        command
    }

    #[cfg(unix)]
    fn install_with_curl(&self, script: &str) -> Output {
        use std::os::unix::fs::PermissionsExt;
        fs::remove_dir_all(self.0.join("target/tools/pgformatter")).unwrap();
        let curl = self.0.join("curl");
        fs::write(&curl, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
        self.xtask("install-pgformatter")
            .env("PATH", &self.0)
            .output()
            .unwrap()
    }
}

#[test]
#[cfg(unix)]
fn reports_missing_perl_without_recommending_reinstallation() {
    let fixture = Fixture::new();
    let result = fixture
        .xtask("sql-style")
        .env("PATH", &fixture.0)
        .output()
        .unwrap();
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("cannot start Perl"), "{stderr}");
    assert!(!stderr.contains("install-pgformatter"), "{stderr}");
}

#[test]
fn reports_perl_exit_status_and_diagnostic() {
    let fixture = Fixture::new();
    fixture.write(
        "target/tools/pgformatter/pg_format",
        r#"warn "missing module\n"; exit 42;"#,
    );
    let result = fixture.check();
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("42") && stderr.contains("missing module"),
        "{stderr}"
    );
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
    assert!(
        stderr.contains("cargo xtask install-pgformatter"),
        "{stderr}"
    );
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
            while (<STDIN>) {}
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
    let source = include_str!("../../../crates/postgres/src/history/archive_work/completion.rs");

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
            while (<STDIN>) {}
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

#[test]
#[cfg(unix)]
fn checks_imported_and_renamed_sqlx_calls_and_macros() {
    let fixture = Fixture::new();
    let source = r#"
use sqlx::{self as database, query, query_scalar as checked};

async fn inspect() {
    use sqlx::query_as as runtime_as;
    query(indoc::indoc!(r"
        SELECT 1
    "))
    .fetch_one(pool)
    .await?;
    runtime_as(indoc::indoc!(r"
        SELECT 2
    "))
    .fetch_one(pool)
    .await?;
    checked!(r"
        SELECT 3
    ")
    .fetch_one(pool)
    .await?;
    database::query(indoc::indoc!(r"
        SELECT 4
    "))
    .fetch_one(pool)
    .await?;
}

mod unrelated {
    fn inspect() {
        query("Choose a report").fetch_one(pool).await;
    }
}
"#;
    fixture.write(OUTSIDE_PILOT, source);
    let formatted = fixture.check();
    assert!(formatted.status.success(), "{formatted:?}");

    fixture.write(
        OUTSIDE_PILOT,
        &source.replace(".fetch_one(pool)\n    .await?", ".fetch_one(pool).await?"),
    );
    let packed = fixture.check();
    assert!(!packed.status.success());
    let stderr = String::from_utf8_lossy(&packed.stderr);
    assert_eq!(
        stderr.matches("put .await on its own line").count(),
        4,
        "{stderr}"
    );
    for query in ["query", "query_as", "query_scalar"] {
        assert!(stderr.contains(&format!(": {query}:")), "{stderr}");
    }
}

#[test]
#[cfg(unix)]
fn checks_chains_for_named_statements_and_collection_elements() {
    let fixture = Fixture::new();
    let source = r#"
const STATEMENT: &str = indoc::indoc!(r"
    SELECT 1
");

async fn inspect() {
    let sql = (STATEMENT);
    sqlx::query(sql)
        .fetch_one(pool)
        .await?;

    let choices = [
        ("SELECT 2", 200),
        (indoc::indoc!(r"
            SELECT 3
        "), 400),
    ];
    for (statement, status) in choices {
        sqlx::raw_sql(statement)
            .execute(pool)
            .await?;
        let unrelated = format!("status {status}");
        sqlx::query(unrelated).fetch_one(pool).await?;
    }

    {
        let sql = "SELECT 4";
        sqlx::query(sql).fetch_one(pool).await?;
    }
}
"#;
    fixture.write(OUTSIDE_PILOT, source);
    let formatted = fixture.check();
    assert!(formatted.status.success(), "{formatted:?}");

    let source = source
        .replace(
            ".fetch_one(pool)\n        .await?",
            ".fetch_one(pool).await?",
        )
        .replace(
            ".execute(pool)\n            .await?",
            ".execute(pool).await?",
        );
    fixture.write(OUTSIDE_PILOT, &source);
    let packed = fixture.check();
    assert!(!packed.status.success());
    let stderr = String::from_utf8_lossy(&packed.stderr);
    assert_eq!(
        stderr.matches("put .await on its own line").count(),
        2,
        "{stderr}"
    );
    assert!(stderr.contains(OUTSIDE_PILOT), "{stderr}");
}

#[test]
#[cfg(unix)]
fn checks_reachable_sql_chains_in_macro_rules_bodies() {
    let fixture = Fixture::new();
    let source = r#"
use sqlx::query as runtime;

macro_rules! run {
    ($pool:expr) => {{
        let result = runtime(indoc::indoc!(r"
            SELECT 1
        "))
        .fetch_one($pool)
        .await?;
        result
    }};
}
"#;
    fixture.write(OUTSIDE_PILOT, source);
    let formatted = fixture.check();
    assert!(formatted.status.success(), "{formatted:?}");

    fixture.write(
        OUTSIDE_PILOT,
        &source.replace(
            ".fetch_one($pool)\n        .await?",
            ".fetch_one($pool).await?",
        ),
    );
    let packed = fixture.check();
    assert!(!packed.status.success());
    let stderr = String::from_utf8_lossy(&packed.stderr);
    assert!(stderr.contains(OUTSIDE_PILOT), "{stderr}");
    assert!(
        stderr.contains("query: put .await on its own line"),
        "{stderr}"
    );
}

#[test]
#[cfg(unix)]
fn checks_limit_and_values_fragments_and_sql_after_block_comments() {
    let fixture = Fixture::new();
    fixture.write(
        "target/tools/pgformatter/pg_format",
        r#"if ($ARGV[0] eq "--version") {
            print "pg_format version 5.11\n";
        } else {
            while (<STDIN>) {
                s/\blimit\b/LIMIT/gi;
                s/\bvalues\s*\(/VALUES (/gi;
                s/\bselect\b/SELECT/gi;
                print;
            }
        }"#,
    );
    let source = r#"
const PAGINATION: &str = "LIMIT 10";
const ROW: &str = "VALUES (1)";
const WITH_COMMENT: &str = "/* test */ SELECT 1";
const WITH_LEADING_COMMENTS: &str = indoc::indoc!(r"
    -- source
    /* explanation */
    VALUES (2)
");
const PROSE: [&str; 4] = [
    "Limit 5 retries",
    "limit access to operators",
    "Values describe the options",
    "/* comment */ Limit changes",
];
"#;
    fixture.write(OUTSIDE_PILOT, source);
    let formatted = fixture.check();
    assert!(formatted.status.success(), "{formatted:?}");

    fixture.write(
        OUTSIDE_PILOT,
        &source
            .replace("LIMIT", "limit")
            .replace("VALUES ", "values")
            .replace("SELECT", "select"),
    );
    let compressed = fixture.check();
    assert!(!compressed.status.success());
    let stderr = String::from_utf8_lossy(&compressed.stderr);
    assert_eq!(
        stderr.matches("SQL fragment: SQL line").count(),
        4,
        "{stderr}"
    );
    for diff in [
        "+LIMIT 10",
        "+VALUES (1)",
        "+/* test */ SELECT 1",
        "+VALUES (2)",
    ] {
        assert!(stderr.contains(diff), "{stderr}");
    }
}

#[test]
#[cfg(unix)]
fn rejects_symlinks_at_tracked_rust_source_paths() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    fixture.write(SOURCE, "fn retention() {}");
    fs::rename(fixture.0.join("crates"), fixture.0.join("moved-crates")).unwrap();
    symlink("moved-crates", fixture.0.join("crates")).unwrap();

    let source = fixture.0.join(OUTSIDE_PILOT);
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    let target = fixture.0.join("source.txt");
    fs::write(&target, "fn example() {}").unwrap();
    symlink(target, source).unwrap();
    fixture.track(OUTSIDE_PILOT);

    let result = fixture.check();
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    for path in [SOURCE, OUTSIDE_PILOT] {
        assert!(
            stderr.contains(&format!("{path} must not use a symlink")),
            "{stderr}"
        );
    }
}

#[test]
#[cfg(unix)]
fn installer_refuses_redirected_tools_before_running_perl() {
    let fixture = Fixture::new();
    let tools = fixture.0.join("target/tools");
    fs::rename(&tools, fixture.0.join("other")).unwrap();
    std::os::unix::fs::symlink(fixture.0.join("other"), tools).unwrap();
    let result = fixture.xtask("install-pgformatter").output().unwrap();
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("target/tools") && stderr.contains("symlink"),
        "{stderr}"
    );
}

#[test]
#[cfg(unix)]
fn installer_cleans_up_an_unverified_download() {
    let fixture = Fixture::new();
    let result = fixture.install_with_curl("printf corrupt");
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("SHA-256"), "{stderr}");
    assert_eq!(
        fs::read_dir(fixture.0.join("target/tools"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn installer_does_not_execute_an_unverified_existing_script() {
    let fixture = Fixture::new();
    fixture.write(
        "target/tools/pgformatter/pg_format",
        r#"open my $f, ">", "executed"; print "pg_format version 5.11\n";"#,
    );
    let result = fixture.xtask("install-pgformatter").output().unwrap();
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(
        stderr.contains("pg_format") && stderr.contains("SHA-256"),
        "{stderr}"
    );
    assert!(!fixture.0.join("executed").exists());
}

#[test]
#[cfg(unix)]
fn installer_bounds_retries_and_never_accepts_an_interrupted_transfer() {
    let fixture = Fixture::new();
    let result = fixture.install_with_curl("echo \"$@\" >> attempts\nprintf partial\nexit 28");
    assert!(!result.status.success());
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains("download failed"), "{stderr}");
    let log = fs::read_to_string(fixture.0.join("attempts")).unwrap();
    assert_eq!(log.lines().count(), 3);
    for args in log.lines() {
        assert!(args.starts_with("--disable "));
        assert!(args.contains("--proto =https --proto-redir =https"));
        assert!(args.contains("--max-redirs 5"));
        assert!(args.contains("--connect-timeout 10 --max-time 60"));
        assert!(args.contains("--max-filesize 4194304"));
        assert!(
            args.ends_with("https://codeload.github.com/darold/pgFormatter/tar.gz/refs/tags/v5.11")
        );
    }
    assert_eq!(
        fs::read_dir(fixture.0.join("target/tools"))
            .unwrap()
            .count(),
        0
    );
}
