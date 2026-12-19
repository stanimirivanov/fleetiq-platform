//! Exercise the native application commands using only a clean committed source tree.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::migrations::git::command as git;

fn check_source(root: &Path) -> Result<(), String> {
    super::nextest::check(root)?;
    checked(
        git(root).args(["diff", "--quiet", "HEAD", "--"]),
        "commit tracked changes before proving application isolation",
    )
}

fn application_source(root: &Path, scratch: &Scratch, revision: &str) -> Result<PathBuf, String> {
    let application = archive_source(root, scratch, revision)?;
    fs::remove_dir_all(application.join("harness"))
        .map_err(|_| "could not remove harness/ from the isolated tree")?;

    Ok(application)
}

fn build(application: &Path) -> Result<(), String> {
    checked(
        cargo(application, &application.join("target"))
            .env("SQLX_OFFLINE", "true")
            .args(["build", "--workspace", "--all-features", "--locked"]),
        "build the locked application workspace without harness/",
    )
}

pub(super) fn run(root: &Path) -> Result<(), String> {
    check_source(root)?;
    let scratch = Scratch::create("app-isolation")?;
    let application = application_source(root, &scratch, "HEAD")?;
    build(&application)?;
    let mut tests = cargo(&application, &application.join("target"));
    tests.args([
        "nextest",
        "run",
        "--workspace",
        "--all-features",
        "--locked",
        "--profile",
        "ci",
    ]);
    super::nextest::isolate(&mut tests);
    checked(
        &mut tests,
        "run the full application test suite without harness/",
    )?;
    doctests(&application)?;
    println!("application isolation passed: locked build, full Nextest suite, and doctests");
    Ok(())
}

fn doctests(application: &Path) -> Result<(), String> {
    checked(
        cargo(application, &application.join("target")).args([
            "test",
            "--workspace",
            "--all-features",
            "--locked",
            "--doc",
        ]),
        "run application doctests without harness/",
    )
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ShardJob {
    Build {
        archive: String,
    },
    Run {
        archive: String,
        part: ShardPart,
        evidence: String,
    },
    Verify {
        archive: String,
        first: String,
        second: String,
        baseline: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ShardPart {
    First,
    Second,
    Baseline,
}

/// Run one pilot job at the same absolute path on independent runners.
/// Compiled fixture and child-process paths cannot be relocated.
pub(crate) fn shards(root: &Path, job: &ShardJob) -> Result<(), String> {
    check_source(root)?;
    let revision = crate::migrations::git::resolve_base(root, "HEAD")
        .map_err(|_| "cannot resolve isolated source revision")?;
    let scratch = Scratch::named("fleetiq-isolation-shards")?;
    let application = application_source(root, &scratch, &revision)?;
    let target = application.join("target");
    if target.try_exists().map_err(|_| "cannot inspect target")? || target.is_symlink() {
        return Err("isolated source needs a fresh target".into());
    }
    let mut command = Command::new("python3");
    isolated_command(&mut command, &application, &target);
    command
        .arg("scripts/application-shards.py")
        .arg("--isolation")
        .arg(revision)
        .arg(root);
    match job {
        ShardJob::Build { archive } => {
            build(&application)?;
            doctests(&application)?;
            command.arg("build").arg(archive);
        }
        ShardJob::Run {
            archive,
            part,
            evidence,
        } => {
            let id = match part {
                ShardPart::First => "1",
                ShardPart::Second => "2",
                ShardPart::Baseline => "baseline",
            };
            command.arg("run").arg(archive).arg(id).arg(evidence);
        }
        ShardJob::Verify {
            archive,
            first,
            second,
            baseline,
        } => {
            command
                .arg("verify")
                .args([archive, first, second, baseline]);
        }
    }
    checked(&mut command, "reconcile isolated application shards")
}

pub(super) fn committed_source(root: &Path, scratch: &Scratch) -> Result<PathBuf, String> {
    archive_source(root, scratch, "HEAD")
}

fn archive_source(root: &Path, scratch: &Scratch, revision: &str) -> Result<PathBuf, String> {
    let archive = scratch.0.join("source.tar");
    let application = scratch.0.join("source");
    fs::create_dir(&application).map_err(|_| "could not create the isolated source directory")?;
    checked(
        git(root)
            .arg("archive")
            .args(["--format=tar", "--output"])
            .arg(&archive)
            .arg(revision),
        "archive the exact committed source",
    )?;
    checked(
        Command::new("tar")
            .arg("-xf")
            .arg(&archive)
            .arg("-C")
            .arg(&application),
        "unpack the committed source",
    )?;
    fs::remove_file(archive).map_err(|_| "could not remove the source archive")?;
    Ok(application)
}

pub(super) fn cargo(source: &Path, target: &Path) -> Command {
    let mut command = Command::new("cargo");
    isolated_command(&mut command, source, target);
    command
}

fn isolated_command(command: &mut Command, source: &Path, target: &Path) {
    command
        .current_dir(source)
        .env("CARGO_TARGET_DIR", target)
        .env("CARGO_INCREMENTAL", "0")
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER");
}

fn checked(command: &mut Command, operation: &str) -> Result<(), String> {
    let status = command
        .status()
        .map_err(|error| format!("could not {operation}: {}", error.kind()))?;
    if !status.success() {
        return Err(format!("failed to {operation} ({status})"));
    }
    Ok(())
}

pub(super) struct Scratch(pub(super) PathBuf);

impl Scratch {
    pub(super) fn create(purpose: &str) -> Result<Self, String> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "could not name the isolation directory")?;
        Self::named(&format!(
            "fleetiq-{purpose}-{}-{}",
            std::process::id(),
            stamp.as_nanos()
        ))
    }

    fn named(name: &str) -> Result<Self, String> {
        let directory = std::env::temp_dir()
            .canonicalize()
            .map_err(|_| "could not resolve the temporary directory")?
            .join(name);
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(&directory)
            .map_err(|_| "could not create a fresh isolation directory")?;
        Ok(Self(directory))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if fs::remove_dir_all(&self.0).is_err() {
            eprintln!("could not clean up the isolation directory");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn application_commands_have_a_private_source_and_target_directory() {
        let scratch = Scratch::create("app-isolation").unwrap();
        let target = scratch.0.join("target");
        let command = cargo(&scratch.0, &target);
        assert_eq!(command.get_current_dir(), Some(scratch.0.as_path()));
        assert!(
            command.get_envs().any(
                |(name, value)| name == "CARGO_TARGET_DIR" && value == Some(target.as_os_str())
            )
        );
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == "RUSTC_WORKSPACE_WRAPPER" && value.is_none())
        );
    }
}
