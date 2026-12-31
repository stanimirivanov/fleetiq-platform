//! One repository-owned acceptance inventory, execution, and metadata evidence.
//!
//! Commands remain ordinary tools rather than an alternate test framework.
//! Missing prerequisites fail the group without claiming a test ran.

pub(crate) mod catalogue;
pub(crate) mod ci;
mod coverage;
mod download;
mod evidence;
pub(crate) mod execution;
pub(crate) mod fizzbee;
mod hardware;
mod isolation;
mod measurements;
pub(crate) mod mqtt;
mod mutation;
mod nextest;
#[cfg(target_os = "linux")]
pub(crate) mod nightly;
pub(crate) mod postgres_fixtures;
pub(crate) mod postgres_grants;
mod pre_push;
mod process;
mod runner;
pub(crate) mod rust_cache;
pub(crate) mod sql_style;
pub(crate) mod tcp;

pub(crate) use catalogue::Group;

use std::{
    fs,
    path::{Component, Path, PathBuf},
};

/// Prints the executable inventory without claiming verification occurred.
pub(crate) fn list() -> Result<(), String> {
    let entries: Vec<_> = catalogue::CHECKS
        .iter()
        .map(evidence::inventory_entry)
        .collect();
    println!(
        "{}",
        serde_json::to_string_pretty(&entries).map_err(|_| "cannot format check inventory")?
    );
    Ok(())
}

/// Runs every selected check and writes a fresh, ignored metadata-only report.
///
/// Returns false if any check failed or could not run. The base is resolved to
/// an ancestor commit before it can appear in command arguments or evidence.
pub(crate) fn run(
    root: &Path,
    group: Group,
    base: Option<&str>,
    serial: bool,
) -> Result<bool, String> {
    if group == Group::Commit {
        process::require_checkout_index(root, std::env::var_os("GIT_INDEX_FILE").as_deref())?;
    }
    runner::run(root, group, base, serial)
}

/// Proves application build and tests in a fresh committed tree without the harness.
pub(crate) fn app_isolation(root: &Path) -> Result<(), String> {
    isolation::run(root)
}

/// Runs the supply-chain group for the outgoing branch commits provided by Git.
pub(crate) fn pre_push() -> Result<(), String> {
    let root =
        std::env::var_os("FLEETIQ_PRE_PUSH_ROOT").ok_or("missing originating push checkout")?;
    pre_push::run(Path::new(&root), std::io::stdin().lock())
}

fn hex(bytes: &[u8]) -> Result<String, String> {
    use std::fmt::Write as _;
    let mut digest = String::new();
    for byte in bytes {
        write!(digest, "{byte:02x}").map_err(|_| "cannot format checksum")?;
    }
    Ok(digest)
}

fn read_regular(root: &Path, relative: &str) -> Result<String, String> {
    fs::read_to_string(regular_file(root, relative)?)
        .map_err(|error| format!("cannot read {relative} as UTF-8: {}", error.kind()))
}

fn regular_file(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let mut candidate = root.to_path_buf();
    for component in Path::new(relative).components() {
        let Component::Normal(component) = component else {
            return Err(format!("{relative} must stay within its source directory"));
        };
        candidate.push(component);
        let metadata = fs::symlink_metadata(&candidate)
            .map_err(|error| format!("cannot read {relative}: {}", error.kind()))?;
        if metadata.file_type().is_symlink() {
            return Err(format!("{relative} must not use a symlink or junction"));
        }
    }
    if !candidate.is_file() {
        return Err(format!("{relative} must be a regular file"));
    }
    Ok(candidate)
}
