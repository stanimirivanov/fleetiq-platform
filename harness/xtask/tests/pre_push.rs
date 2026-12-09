//! Exercise the installed hook through Git's real local push interface.

#![cfg(test)]
#![cfg(unix)]

use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};

const XTASK: &str = env!("CARGO_BIN_EXE_fleetiq-xtask");

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let root = env::temp_dir().join(format!(
            "fleetiq-pre-push-test-{}-{}",
            std::process::id(),
            stamp.as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn executable(path: &Path) {
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn git(root: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Pre-push Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ]);
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_NAMESPACE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CONFIG",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
    ] {
        command.env_remove(name);
    }
    command
}

fn checked(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn run_git(root: &Path, args: &[&str]) -> String {
    checked(git(root).args(args).output().unwrap())
}

fn install_hook_and_tools(source: &Path, tools: &Path) -> std::ffi::OsString {
    let hooks = source.join("harness/hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("pre-push");
    let hook_source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../hooks/pre-push");
    fs::copy(hook_source, &hook).unwrap();
    assert_ne!(fs::metadata(&hook).unwrap().permissions().mode() & 0o111, 0);
    run_git(source, &["config", "core.hooksPath", "harness/hooks"]);
    write_receipt_templates(tools);
    let cargo = tools.join("cargo");
    fs::write(
        &cargo,
        r#"#!/bin/sh
set -eu
case "$*" in
    "run --locked --manifest-path harness/Cargo.toml -- verify --pre-push")
        test "$TEST_POLICY_CASE" != cargo-unavailable
        test "$PWD" != "$TEST_SOURCE"
        test "$FLEETIQ_PRE_PUSH_ROOT" = "$TEST_SOURCE"
        test ! -f .cargo/config.toml
        test "$(cat harness/Cargo.toml)" = 'committed harness'
        exec "$TEST_XTASK" verify --pre-push
        ;;
    "xtask verify --group supply-chain")
        commit=$(git rev-parse HEAD)
        test "$(cat Cargo.lock)" = "clean locked graph"
        test -z "$(git status --porcelain)"
        mkdir -p target/verification
        case "$TEST_POLICY_CASE" in
            pass|bad-schema|wrong-source|unexpected-data|failed-with-passing-receipt) result=passed ;;
            passed-with-failed-receipt) result=failed ;;
            advisory)
                echo 'error[vulnerability]: RUSTSEC-2000-0001 affects fixture-dependency 1.0.0' >&2
                result=failed ;;
            fetch)
                echo 'error: could not fetch the advisory database' >&2
                result=failed ;;
            prerequisite)
                echo 'supply-chain: not run, pinned cargo-deny unavailable'
                result=not-run ;;
            *) exit 98 ;;
        esac
        case "$TEST_POLICY_CASE" in
            wrong-source) reported_commit=0000000000000000000000000000000000000001 ;;
            *) reported_commit=$commit ;;
        esac
        template="$(dirname "$0")/$result.json"
        receipt="target/verification/supply-chain-$commit-$$.json"
        case "$TEST_POLICY_CASE" in
            bad-schema) sed "s/FIXTURE_COMMIT/$reported_commit/g; s/\"schema_version\":1/\"schema_version\":999/" "$template" > "$receipt" ;;
            unexpected-data) sed "s/FIXTURE_COMMIT/$reported_commit/g; s/\"schema_version\":1/\"stdout\":\"arbitrary data\",\"schema_version\":1/" "$template" > "$receipt" ;;
            *) sed "s/FIXTURE_COMMIT/$reported_commit/g" "$template" > "$receipt" ;;
        esac
        printf '%s\n' "$commit" >> "$TEST_INVOCATIONS"
        case "$TEST_POLICY_CASE" in
            passed-with-failed-receipt) exit 0 ;;
            failed-with-passing-receipt) exit 1 ;;
        esac
        test "$result" = passed
        ;;
    *) exit 99 ;;
esac
"#,
    )
    .unwrap();
    executable(&cargo);
    env::join_paths(
        std::iter::once(tools.to_path_buf()).chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap()
}

#[test]
fn push_verifies_each_distinct_branch_tip_from_an_isolated_checkout() {
    let fixture = Fixture::new();
    let source = fixture.0.join("source");
    let remote = fixture.0.join("remote");
    let tools = fixture.0.join("tools");
    let invocations = fixture.0.join("invocations");
    for directory in [&source, &remote, &tools] {
        fs::create_dir(directory).unwrap();
    }
    run_git(&source, &["init", "--initial-branch=current"]);
    run_git(&remote, &["init", "--bare", "--initial-branch=current"]);
    fs::write(source.join("Cargo.lock"), "clean locked graph\n").unwrap();
    fs::write(source.join(".gitattributes"), "Cargo.lock text eol=crlf\n").unwrap();
    fs::write(source.join("README.md"), "# initial\n").unwrap();
    write_bootstrap_inputs(&source);
    fs::write(source.join(".gitignore"), "/target/\n/harness/hooks/\n").unwrap();
    run_git(&source, &["add", "."]);
    run_git(&source, &["commit", "-m", "clean base"]);
    let clean = run_git(&source, &["rev-parse", "HEAD"]);
    run_git(&source, &["switch", "-c", "outgoing"]);
    fs::write(source.join("README.md"), "# docs only\n").unwrap();
    run_git(&source, &["commit", "-am", "docs only"]);
    let outgoing = run_git(&source, &["rev-parse", "HEAD"]);
    commit_nonregular_tips(&source, &fixture.0.join("external-deny.toml"));
    run_git(&source, &["switch", "current"]);
    fs::write(source.join("Cargo.lock"), "different staged graph\n").unwrap();
    run_git(&source, &["add", "Cargo.lock"]);
    fs::write(source.join("Cargo.lock"), "different working graph\n").unwrap();
    fs::write(source.join(".cargo/config.toml"), "[malformed\n").unwrap();
    fs::write(source.join("harness/Cargo.toml"), "malformed manifest\n").unwrap();
    let before = run_git(&source, &["status", "--porcelain"]);

    let before_index = fs::read(source.join(".git/index")).unwrap();
    let path = install_hook_and_tools(&source, &tools);
    let config = fs::read(source.join(".git/config")).unwrap();
    let push = |policy_case: &str, specs: &[&str]| {
        git(&source)
            .args(["push", remote.to_str().unwrap()])
            .args(specs)
            .env("PATH", &path)
            .env("TEST_XTASK", XTASK)
            .env("TEST_SOURCE", &source)
            .env("TEST_INVOCATIONS", &invocations)
            .env("TEST_POLICY_CASE", policy_case)
            .output()
            .unwrap()
    };
    checked(push(
        "pass",
        &[
            "outgoing:refs/heads/first",
            "outgoing:refs/heads/second",
            "current:refs/heads/third",
        ],
    ));
    let calls = fs::read_to_string(&invocations).unwrap();
    let mut observed: Vec<_> = calls.lines().collect();
    observed.sort_unstable();
    let mut expected = [outgoing.as_str(), clean.as_str()];
    expected.sort_unstable();
    assert_eq!(observed, expected);
    assert_eq!(
        run_git(&remote, &["rev-parse", "refs/heads/first"]),
        outgoing
    );

    verify_blocked_updates(&source, &remote, &outgoing, &clean, push);
    verify_nonregular_updates(&remote, &clean, push);
    verify_invalid_receipts(&source, &remote, &clean, push);

    let before_calls = fs::read_to_string(&invocations).unwrap();
    checked(push(
        "cargo-unavailable",
        &[":refs/heads/second", "outgoing:refs/tags/fixture"],
    ));
    assert_eq!(fs::read_to_string(invocations).unwrap(), before_calls);
    assert_eq!(
        run_git(&remote, &["rev-parse", "refs/tags/fixture"]),
        outgoing
    );
    assert!(
        !git(&remote)
            .args(["show-ref", "--verify", "refs/heads/second"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(run_git(&source, &["rev-parse", "HEAD"]), clean);
    assert_eq!(fs::read(source.join(".git/index")).unwrap(), before_index);
    assert_eq!(fs::read(source.join(".git/config")).unwrap(), config);
    assert_eq!(run_git(&source, &["status", "--porcelain"]), before);
}

fn verify_blocked_updates(
    source: &Path,
    remote: &Path,
    outgoing: &str,
    clean: &str,
    push: impl Fn(&str, &[&str]) -> Output,
) {
    for (policy_case, diagnostic, result) in [
        (
            "advisory",
            "RUSTSEC-2000-0001 affects fixture-dependency 1.0.0",
            "failed",
        ),
        ("fetch", "could not fetch the advisory database", "failed"),
        (
            "prerequisite",
            "not run, pinned cargo-deny unavailable",
            "not-run",
        ),
    ] {
        let rejected = push(policy_case, &["outgoing:refs/heads/third"]);
        assert!(!rejected.status.success());
        let console = [rejected.stdout, rejected.stderr].concat();
        let console = String::from_utf8_lossy(&console);
        assert!(console.contains(diagnostic), "{console}");
        assert_eq!(run_git(remote, &["rev-parse", "refs/heads/third"]), clean);
        let receipt = console
            .lines()
            .find_map(|line| line.strip_prefix("pre-push verification evidence: "))
            .unwrap();
        let receipt: serde_json::Value =
            serde_json::from_slice(&fs::read(source.join(receipt)).unwrap()).unwrap();
        assert_eq!(receipt["source"]["commit"], outgoing);
        assert_eq!(receipt["checks"][0]["result"]["status"], result);
    }
}

fn commit_nonregular_tips(source: &Path, outside: &Path) {
    fs::write(outside, "# ambient policy\n").unwrap();
    run_git(source, &["switch", "-c", "redirected"]);
    std::os::unix::fs::symlink(outside, source.join("deny.toml")).unwrap();
    run_git(source, &["add", "deny.toml"]);
    run_git(source, &["commit", "-m", "redirected policy"]);

    run_git(source, &["switch", "-c", "submodule", "outgoing"]);
    let head = run_git(source, &["rev-parse", "HEAD"]);
    run_git(
        source,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{head},harness-extra"),
        ],
    );
    run_git(source, &["commit", "-m", "gitlink"]);
}

fn verify_nonregular_updates(remote: &Path, clean: &str, push: impl Fn(&str, &[&str]) -> Output) {
    for (spec, path) in [
        ("redirected:refs/heads/third", "deny.toml"),
        ("submodule:refs/heads/third", "harness-extra"),
    ] {
        let rejected = push("pass", &[spec]);
        assert!(!rejected.status.success());
        let stderr = String::from_utf8_lossy(&rejected.stderr);
        assert!(
            stderr.contains("regular file") && stderr.contains(path),
            "{stderr}"
        );
        assert_eq!(run_git(remote, &["rev-parse", "refs/heads/third"]), clean);
    }
}

fn write_bootstrap_inputs(source: &Path) {
    fs::create_dir(source.join(".cargo")).unwrap();
    fs::write(source.join(".cargo/config.toml"), "[alias]\n").unwrap();
    fs::create_dir_all(source.join("harness/xtask/src")).unwrap();
    fs::write(source.join("harness/Cargo.toml"), "committed harness\n").unwrap();
    fs::write(source.join("harness/Cargo.lock"), "").unwrap();
    fs::write(source.join("harness/xtask/Cargo.toml"), "").unwrap();
    fs::write(source.join("harness/xtask/src/main.rs"), "").unwrap();
    fs::write(source.join("rust-toolchain.toml"), "").unwrap();
}

fn write_receipt_templates(tools: &Path) {
    let inventory = checked(
        Command::new(XTASK)
            .args(["verify", "--list"])
            .output()
            .unwrap(),
    );
    let inventory: Vec<Value> = serde_json::from_str(&inventory).unwrap();
    let checks: Vec<_> = inventory
        .into_iter()
        .filter(|check| check["group"] == "supply-chain")
        .collect();
    let observed_tools: std::collections::BTreeMap<_, _> = checks
        .iter()
        .flat_map(|check| check["tools"].as_array().unwrap())
        .map(|tool| (tool["name"].as_str().unwrap(), &tool["required"]))
        .collect();
    let tool_observations: Vec<_> = observed_tools
        .into_iter()
        .map(|(tool, version)| json!({"tool":tool,"version":version,"blocker":null}))
        .collect();
    for (status, result) in [
        ("passed", json!({"status":"passed","exit_code":0})),
        ("failed", json!({"status":"failed","exit_code":1})),
        (
            "not-run",
            json!({"status":"not-run","reason":"pinned cargo-deny unavailable"}),
        ),
    ] {
        let source = json!({"commit":"FIXTURE_COMMIT","dirty":false});
        let mut checks = checks.clone();
        for check in &mut checks {
            check["result"] = result.clone();
            check["elapsed_ms"] = json!(0);
            check["execution_adapter"] = json!("external-tool");
            check["executed_args"] = if status == "not-run" {
                Value::Null
            } else {
                check["args"].clone()
            };
        }
        let receipt = json!({
            "schema_version": 1,
            "group": "supply-chain",
            "source": source,
            "source_at_end": source,
            "trusted_base": null,
            "tool_observations": tool_observations,
            "run_blocker": null,
            "complete_pass": status == "passed",
            "checks": checks,
        });
        fs::write(tools.join(format!("{status}.json")), receipt.to_string()).unwrap();
    }
}

fn verify_invalid_receipts(
    source: &Path,
    remote: &Path,
    clean: &str,
    push: impl Fn(&str, &[&str]) -> Output,
) {
    let receipts = source.join("target/verification");
    let before = fs::read_dir(&receipts).unwrap().count();
    for policy_case in [
        "bad-schema",
        "wrong-source",
        "unexpected-data",
        "failed-with-passing-receipt",
        "passed-with-failed-receipt",
    ] {
        let rejected = push(policy_case, &["outgoing:refs/heads/third"]);
        let stderr = String::from_utf8_lossy(&rejected.stderr);
        assert!(!rejected.status.success(), "{policy_case}: {stderr}");
        assert!(
            stderr.contains("invalid isolated verification receipt"),
            "{stderr}"
        );
        assert_eq!(run_git(remote, &["rev-parse", "refs/heads/third"]), clean);
        assert_eq!(fs::read_dir(&receipts).unwrap().count(), before);
    }
}
