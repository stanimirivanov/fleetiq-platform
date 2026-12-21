//! PostgreSQL formatting in Git-tracked Rust source.

mod install;
pub(crate) use install::install;
mod source;

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

use super::read_regular;
use crate::migrations::git;
use source::{Queries, Query};

const CONFIG: &str = "harness/sql-style/pg_format.conf";
const FORMATTER: &str = "target/tools/pgformatter";
pub(super) const VERSION: &str = "5.11";

pub(crate) fn check(root: &Path) -> Result<(), String> {
    version(root)?;
    read_regular(root, CONFIG)?;
    let tracked = git::command(root)
        .args(["ls-files", "-z", "--", "*.rs"])
        .output()
        .map_err(|error| format!("could not list tracked Rust source: {}", error.kind()))?;
    if !tracked.status.success() {
        return Err(format!(
            "could not list tracked Rust source: {}",
            tracked.status
        ));
    }
    let names = std::str::from_utf8(&tracked.stdout)
        .map_err(|_| "Git reported a non-UTF-8 Rust path")?
        .split_terminator('\0')
        .collect::<BTreeSet<_>>();
    let mut errors = Vec::new();
    let mut formatted = BTreeMap::new();
    let mut statements = 0;
    for name in &names {
        match read_regular(root, name).and_then(|code| Queries::find(name, &code)) {
            Ok(queries) => {
                errors.extend(queries.errors);
                for query in queries.found {
                    let canonical = formatted
                        .entry(query.sql.clone())
                        .or_insert_with(|| format_sql(root, &query.sql));
                    match canonical {
                        Ok(canonical) => errors.extend(check_layout(&query, canonical).err()),
                        Err(error) => errors.push(format!("{}: {error}", query.location)),
                    }
                    statements += 1;
                }
            }
            Err(error) => errors.push(error),
        }
    }
    if errors.is_empty() {
        println!(
            "SQL style passed for {statements} statements and fragments in {} tracked Rust files",
            names.len()
        );
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

fn formatter(root: &Path, directory: &Path) -> Command {
    let mut command = Command::new("perl");
    command
        .arg(directory.join("pg_format"))
        .current_dir(root)
        .env_remove("PERL5OPT")
        .env_remove("PERL5LIB")
        .env_remove("PERLLIB");
    command
}

pub(super) fn version(root: &Path) -> Result<String, String> {
    probe(root, &root.join(FORMATTER))
}

fn probe(root: &Path, directory: &Path) -> Result<String, String> {
    let required =
        || format!("pgFormatter {VERSION} is required; run cargo xtask install-pgformatter");
    if !directory.join("pg_format").is_file() {
        return Err(required());
    }
    let output = formatter(root, directory)
        .arg("--version")
        .output()
        .map_err(|error| format!("cannot start Perl for pgFormatter: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "Perl pgFormatter version probe failed with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    if std::str::from_utf8(&output.stdout)
        .ok()
        .and_then(|line| line.trim().strip_prefix("pg_format version "))
        == Some(VERSION)
    {
        return Ok(VERSION.to_owned());
    }
    Err(required())
}

fn format_sql(root: &Path, actual: &str) -> Result<String, String> {
    let mut child = formatter(root, &root.join(FORMATTER))
        .args(["--no-rcfile", "--config", CONFIG, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("pgFormatter could not start: {}", error.kind()))?;
    let input = child
        .stdin
        .take()
        .ok_or("pgFormatter input is unavailable")?
        .write_all(actual.as_bytes());
    let output = child
        .wait_with_output()
        .map_err(|error| format!("pgFormatter could not finish: {}", error.kind()))?;
    input.map_err(|error| format!("could not send SQL to pgFormatter: {}", error.kind()))?;
    if !output.status.success() {
        return Err(format!("pgFormatter failed with {}", output.status));
    }
    String::from_utf8(output.stdout).map_err(|_| "pgFormatter output was not UTF-8".to_owned())
}

fn check_layout(query: &Query, formatted: &str) -> Result<(), String> {
    let context = &query.location;
    let actual = query.sql.as_str();
    if query.multiline {
        return compare_layout(context, actual, formatted);
    }
    if source::requires_block(formatted) {
        return Err(format!(
            "{context}: use a multiline SQL block for a complex statement"
        ));
    }
    let compact = formatted
        .lines()
        .map(str::trim)
        .collect::<Vec<_>>()
        .join(" ");
    compare_layout(context, actual.trim_end(), &compact)
}

fn compare_layout(context: &str, actual: &str, formatted: &str) -> Result<(), String> {
    if actual == formatted {
        return Ok(());
    }

    let mut old_lines = actual.split('\n');
    let mut new_lines = formatted.split('\n');
    let mut line = 1;
    let (old, new) = loop {
        let old = old_lines.next();
        let new = new_lines.next();
        if old != new {
            break (old.unwrap_or_default(), new.unwrap_or_default());
        }
        line += 1;
    };
    Err(format!(
        "{context}: SQL line {line} differs from pgFormatter {VERSION}\n-{old}\n+{new}\n\
         See docs/development/harness.md#sql-formatting for the formatter command."
    ))
}
