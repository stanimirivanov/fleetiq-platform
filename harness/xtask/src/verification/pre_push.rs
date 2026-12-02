//! Adapts native Git pre-push input to ordinary supply-chain verification.

use std::{
    collections::BTreeSet,
    fs,
    io::BufRead,
    path::Path,
    process::{Command, Stdio},
};

use crate::migrations::git::{self, isolate_repository};

use super::{Group, evidence, isolation};

pub(super) fn run(root: &Path, input: impl BufRead) -> Result<(), String> {
    let tips = branch_tips(input)?;
    if tips.is_empty() {
        return Ok(());
    }

    let scratch = isolation::Scratch::create("pre-push")
        .map_err(|error| format!("{error}; supply-chain verification not run"))?;
    let mut passed = true;
    for tip in tips {
        println!("pre-push supply-chain verification for {tip}");
        if let Err(error) = verify(root, &scratch.0, &tip) {
            eprintln!("pre-push {tip}: {error}");
            passed = false;
        }
    }
    if passed {
        Ok(())
    } else {
        Err("pre-push supply-chain verification incomplete; inspect the diagnostics above".into())
    }
}

fn branch_tips(input: impl BufRead) -> Result<BTreeSet<String>, String> {
    let mut tips = BTreeSet::new();
    for line in input.split(b'\n') {
        let line = line.map_err(|_| "cannot read Git pre-push input")?;
        // Git emits local ref, local object, destination ref, destination object.
        let mut fields = line.rsplitn(4, |byte| *byte == b' ');
        let (Some(remote_object), Some(destination), Some(object), Some(local_ref)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err("invalid Git pre-push input".into());
        };
        if local_ref.is_empty()
            || !destination.starts_with(b"refs/")
            || !valid_object_id(object)
            || !valid_object_id(remote_object)
        {
            return Err("invalid Git pre-push input".into());
        }
        if !destination.starts_with(b"refs/heads/") {
            continue;
        }
        if object.iter().any(|byte| *byte != b'0') {
            tips.insert(String::from_utf8_lossy(object).into_owned());
        }
    }
    Ok(tips)
}

fn valid_object_id(value: &[u8]) -> bool {
    matches!(value.len(), 40 | 64) && value.iter().all(u8::is_ascii_hexdigit)
}

fn verify(root: &Path, scratch: &Path, tip: &str) -> Result<(), String> {
    require_regular_tree(root, tip)?;
    let candidate = scratch.join(tip);
    git_step(
        git(root)
            .args([
                "clone",
                "--shared",
                "--no-checkout",
                "--quiet",
                "--template=",
                "--",
            ])
            .arg(root)
            .arg(&candidate),
        "create an isolated local checkout",
    )?;
    let info = candidate.join(".git/info");
    fs::create_dir_all(&info)
        .and_then(|()| {
            fs::write(
                info.join("attributes"),
                "* -text -eol -ident -filter -working-tree-encoding\n",
            )
        })
        .map_err(|_| "could not disable checkout transformations; verification not run")?;
    git_step(
        git(&candidate)
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(["checkout", "--detach", "--quiet", tip, "--"]),
        "check out the outgoing commit",
    )?;
    let head = git(&candidate)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .map_err(|_| "could not resolve detached HEAD; verification not run")?;
    if !head.status.success() || head.stdout.strip_suffix(b"\n") != Some(tip.as_bytes()) {
        return Err("isolated HEAD differs from the outgoing commit; verification not run".into());
    }

    let mut verify = isolation::cargo(&candidate, &scratch.join("cargo-target"));
    isolate_repository(&mut verify);
    isolate_checkout_settings(&mut verify);
    verify
        .args(["xtask", "verify", "--group", "supply-chain"])
        .stdin(Stdio::null());
    let status = verify
        .status()
        .map_err(|_| "could not start Cargo; supply-chain verification not run")?;
    let receipt = evidence::retain(&candidate, root, Group::SupplyChain, tip, status.success())
        .map_err(|error| format!("supply-chain verifier exited with {status}, and {error}"))?;
    println!("pre-push verification evidence: {receipt}");
    if !status.success() {
        return Err("supply-chain verifier reported failed or not-run checks".into());
    }
    Ok(())
}

fn require_regular_tree(root: &Path, tip: &str) -> Result<(), String> {
    let output = git(root)
        .args(["ls-tree", "-r", "-z", tip, "--"])
        .output()
        .map_err(|_| "could not inspect the outgoing tree; verification not run")?;
    if !output.status.success() {
        return Err("could not inspect the outgoing tree; verification not run".into());
    }
    for entry in output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        if entry.starts_with(b"100644 blob ") || entry.starts_with(b"100755 blob ") {
            continue;
        }
        let path = entry
            .splitn(2, |byte| *byte == b'\t')
            .nth(1)
            .unwrap_or_default();
        let path = String::from_utf8_lossy(path);
        return Err(format!(
            "outgoing path {path:?} must be a regular file; verification not run"
        ));
    }
    Ok(())
}

fn git(root: &Path) -> Command {
    let mut command = git::command(root);
    isolate_checkout_settings(&mut command);
    command.arg("--no-replace-objects");
    command
}

fn isolate_checkout_settings(command: &mut Command) {
    command
        .env_remove("GIT_CONFIG")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env_remove("GIT_ATTR_SOURCE")
        .env("GIT_ATTR_NOSYSTEM", "1");
}

fn git_step(command: &mut Command, operation: &str) -> Result<(), String> {
    let status = command
        .stdin(Stdio::null())
        .status()
        .map_err(|_| format!("could not {operation}; verification not run"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "could not {operation} ({status}); verification not run"
        ))
    }
}
