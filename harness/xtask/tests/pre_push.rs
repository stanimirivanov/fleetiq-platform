//! Exercise the installed hook through Git's real local push interface.

#![cfg(unix)]

use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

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
    let cargo = tools.join("cargo");
    fs::write(
        &cargo,
        r#"#!/bin/sh
set -eu
case "$*" in
    "xtask verify --pre-push")
        test "$TEST_POLICY_CASE" != cargo-unavailable
        exec "$TEST_XTASK" verify --pre-push
        ;;
    "xtask verify --group supply-chain")
        commit=$(git rev-parse HEAD)
        test "$(cat Cargo.lock)" = "clean locked graph"
        test -z "$(git status --porcelain)"
        mkdir -p target/verification
        case "$TEST_POLICY_CASE" in
            pass) result=passed ;;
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
        printf '{"source":{"commit":"%s"},"result":"%s"}\n' "$commit" "$result" > "target/verification/supply-chain-$commit-$$.json"
        printf '%s\n' "$commit" >> "$TEST_INVOCATIONS"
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
    fs::write(source.join("README.md"), "# initial\n").unwrap();
    fs::write(source.join(".gitignore"), "/target/\n/harness/hooks/\n").unwrap();
    run_git(&source, &["add", "."]);
    run_git(&source, &["commit", "-m", "clean base"]);
    let clean = run_git(&source, &["rev-parse", "HEAD"]);
    run_git(&source, &["switch", "-c", "outgoing"]);
    fs::write(source.join("README.md"), "# docs only\n").unwrap();
    run_git(&source, &["commit", "-am", "docs only"]);
    let outgoing = run_git(&source, &["rev-parse", "HEAD"]);
    run_git(&source, &["switch", "current"]);
    fs::write(source.join("Cargo.lock"), "different staged graph\n").unwrap();
    run_git(&source, &["add", "Cargo.lock"]);
    fs::write(source.join("Cargo.lock"), "different working graph\n").unwrap();
    let before = run_git(&source, &["status", "--porcelain"]);

    let before_index = fs::read(source.join(".git/index")).unwrap();
    let path = install_hook_and_tools(&source, &tools);
    let config = fs::read(source.join(".git/config")).unwrap();
    let push = |policy_case: &str, specs: &[&str]| {
        git(&source)
            .args(["push", remote.to_str().unwrap()])
            .args(specs)
            .env("PATH", &path)
            .env("TEST_XTASK", env!("CARGO_BIN_EXE_fleetiq-xtask"))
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
        assert_eq!(receipt["result"], result);
    }
}
