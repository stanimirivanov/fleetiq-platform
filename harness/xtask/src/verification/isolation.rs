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

fn application_source(root: &Path, scratch: &Scratch) -> Result<PathBuf, String> {
    let application = committed_source(root, scratch)?;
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
    let application = application_source(root, &scratch)?;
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
    let measurements = super::measurements::Measurements::prepare(&application, &mut tests)?;
    checked(
        &mut tests,
        "run the full application test suite without harness/",
    )?;
    measurements.verify()?;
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

pub(super) fn committed_source(root: &Path, scratch: &Scratch) -> Result<PathBuf, String> {
    let archive = scratch.0.join("source.tar");
    let application = scratch.0.join("source");
    fs::create_dir(&application).map_err(|_| "could not create the isolated source directory")?;
    checked(
        git(root)
            .arg("archive")
            .args(["--format=tar", "--output"])
            .arg(&archive)
            .arg("HEAD"),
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
    command
        .current_dir(source)
        .env("CARGO_TARGET_DIR", target)
        .env("CARGO_INCREMENTAL", "0")
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER");
    command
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
        let parent = std::env::temp_dir()
            .canonicalize()
            .map_err(|_| "could not resolve the temporary directory")?;
        Self::create_in(&parent, purpose)
    }

    pub(super) fn create_in(parent: &Path, purpose: &str) -> Result<Self, String> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "could not name the isolation directory")?;
        let name = format!(
            "fleetiq-{purpose}-{}-{}",
            std::process::id(),
            stamp.as_nanos()
        );
        let directory = parent.join(name);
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
mod application_tests;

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
