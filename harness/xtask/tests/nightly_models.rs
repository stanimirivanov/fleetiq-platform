//! Exercise the runner CLI against disposable tools, reports and workflow inputs.
#![cfg(test)]
#![cfg(target_os = "linux")]

use serde_json::{Value, json};
use std::{
    env,
    fmt::Write,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let root = env::temp_dir().join(format!(
            "nightly-{}-{}",
            std::process::id(),
            stamp.as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let fixture = Self(root);
        fixture.tool("git", &format!("echo {}", "a".repeat(40)));
        fixture.tool("cargo", "echo \"$@\" >> commands; exit 124");
        fixture
    }

    fn tool(&self, name: &str, body: &str) {
        let file = self.0.join(name);
        fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn command(&self, seed: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_fleetiq-xtask"));
        cmd.args(["nightly-models", seed])
            .current_dir(&self.0)
            .env("PATH", format!("{}:/usr/bin:/bin", self.0.display()))
            .env("GITHUB_ACTIONS", "true")
            .env("GITHUB_REF", "refs/heads/main")
            .env("GITHUB_SHA", "a".repeat(40))
            .env("GITHUB_EVENT_NAME", "workflow_dispatch")
            .env("GITHUB_REPOSITORY", "stanimirivanov/fleetiq-platform");
        cmd
    }

    fn report(&self) -> PathBuf {
        self.0.join("target/nightly-models/report.json")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn rejects_bad_seeds_and_untrusted_events_before_execution() {
    let f = Fixture::new();
    fs::create_dir_all(f.report().parent().unwrap()).unwrap();
    for (seed, key, value) in [
        ("0", "", ""),
        ("006", "", ""),
        ("4294967295", "", ""),
        ("664", "GITHUB_REF", "refs/heads/topic"),
        ("664", "GITHUB_EVENT_NAME", "pull_request"),
        ("664", "GITHUB_REPOSITORY", "fork/platform"),
    ] {
        fs::write(f.report(), "stale").unwrap();
        let mut command = f.command(seed);
        if !key.is_empty() {
            command.env(key, value);
        }
        let output = command.output().unwrap();
        assert!(!output.status.success());
        let expected = if seed == "664" {
            "Expected trusted main schedule or replay"
        } else {
            "Expected a decimal base seed in 1..4294967294"
        };
        assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), expected);
        assert!(!f.report().exists());
        assert!(!f.0.join("commands").exists());
    }
}

#[test]
fn linked_parents_never_redirect_cleanup_or_writes() {
    for parent in ["target", "target/nightly-models"] {
        let f = Fixture::new();
        let link = f.0.join(parent);
        let other = f.0.join("other");
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        fs::create_dir_all(other.join("nightly-models")).unwrap();
        symlink(&other, &link).unwrap();
        fs::write(f.report(), "untouched").unwrap();
        for seed in ["0", "664"] {
            let result = f.command(seed).output().unwrap();
            assert!(!result.status.success());
            assert!(String::from_utf8_lossy(&result.stderr).contains("Unsafe report directory"));
            assert_eq!(fs::read_to_string(f.report()).unwrap(), "untouched");
        }
    }
}

#[test]
fn schedule_derives_seed_and_replaces_hard_links_privately() {
    let f = Fixture::new();
    let sentinel = f.0.join("sentinel");
    fs::create_dir_all(f.report().parent().unwrap()).unwrap();
    fs::write(&sentinel, "untouched").unwrap();
    fs::hard_link(&sentinel, f.report()).unwrap();
    let output = f
        .command("")
        .env("GITHUB_EVENT_NAME", "schedule")
        .env("GITHUB_RUN_ID", "2000000164")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(fs::read_to_string(sentinel).unwrap(), "untouched");
    let file = fs::metadata(f.report()).unwrap();
    assert_eq!(file.mode() & 0o777, 0o600);
    assert_eq!(file.nlink(), 1);
    let data: Value = serde_json::from_slice(&fs::read(f.report()).unwrap()).unwrap();
    assert_eq!(data["base_seed"], 1328);
    assert_eq!(data["event"], "schedule");
    assert_eq!(data["runs"].as_array().unwrap().len(), 5);
    assert_eq!(data["status"], "failed");
}

const PROPERTY: &str = r"test example ... Hegel exploration Settings { test_cases: 256, verbosity: Normal, nondeterminism_strictness: Error, seed: Some(664), derandomize: false, database: Disabled, database_key: None, unbounded_choices: false, suppress_health_check: [], phases: [Generate, Target, Shrink], report_multiple_failures: false, stop_on_first_failure: true, show_statistics: true, print_blob: true, backend: Default }
Statistics (over 256 test cases):
  - during generate phase (0.012 seconds):
    - Typical runtimes: < 1ms
    - 256 passing, 0 failing, and 0 invalid test cases

  - Stopped because settings.test_cases=256
ok
";

impl Fixture {
    fn success() -> Self {
        let f = Self::new();
        f.tool(
            "cargo",
            r#"echo "$@ ${FLEETIQ_HEGEL_SEED:-}" >> commands
test -z "$HEGEL_SEED" || exit 3
if [ "$4" = fleetiq-domain ]; then
    test "$HEGEL_STATISTICS" = 1 || exit 4
fi
file="$6-$FLEETIQ_HEGEL_SEED"
if [ -f timeout-first ] && [ "$file" = strict_text_properties-664 ] && [ "$8" != --list ]; then exit 124; fi
if [ "$8" = --list ]; then file="$file.list"; fi
cat "$file""#,
        );
        for (suite, src) in [
            (
                "strict_text_properties",
                include_str!("../../../crates/domain/tests/strict_text_properties.rs"),
            ),
            (
                "aggregate_properties",
                include_str!("../../../crates/domain/tests/aggregate_properties.rs"),
            ),
        ] {
            let names: Vec<_> = src
                .lines()
                .filter(|line| line.ends_with("(tc: TestCase) {"))
                .map(|line| {
                    line.split_whitespace()
                        .nth(1)
                        .unwrap()
                        .split('(')
                        .next()
                        .unwrap()
                })
                .collect();
            for seed in ["664", "665"] {
                let body = names
                    .iter()
                    .map(|name| PROPERTY.replace("example", name).replace("664", seed))
                    .collect::<String>();
                f.suite(&format!("{suite}-{seed}"), &names, &body);
            }
        }
        let trace_names = [
            "first_receipt_trace::replays_contested_exact_first_receipt",
            "first_receipt_trace::replays_contested_conflicting_first_receipt",
            "first_receipt_trace::rejects_incorrect_contested_retry_outcome",
        ];
        let mut body = String::new();
        for (name, retry, outcome) in [
            (trace_names[0], "exact", "already_present"),
            (trace_names[1], "conflict", "identity_collision"),
            (trace_names[2], "exact", "already_present"),
        ] {
            let mut states = Vec::new();
            for phase in ["initial", "first_parked", "retry_waiting"] {
                states.push(json!({"phase":phase,"retry":retry,"receipt":"absent","first_result":"pending","retry_result":"pending"}));
            }
            states.push(json!({"phase":"committed","retry":retry,"receipt":"original_at_1000_ms","first_result":"appended","retry_result":outcome}));
            let event = json!({"states":states,"duration_ms":148});
            writeln!(body, "test {name} ... FleetIQ trace {event}").unwrap();
            if name == trace_names[2] {
                let expected = &states[3];
                let mut observed = expected.clone();
                observed["retry_result"] = json!("appended");
                let mismatch = json!({"step":3,"expected":expected,"observed":observed});
                writeln!(
                    body,
                    "FleetIQ mismatch {mismatch}\nFleetIQ control rejected"
                )
                .unwrap();
            }
            body.push_str("ok\n");
        }
        f.suite("accepted_message_log-", &trace_names, &body);
        f
    }
    fn suite(&self, path: &str, names: &[&str], body: &str) {
        let mut listing = String::new();
        for name in names {
            writeln!(listing, "{name}: test").unwrap();
        }
        fs::write(self.0.join(format!("{path}.list")), listing).unwrap();
        fs::write(self.0.join(path),format!("{body}\ntest result: ok. {} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s\n",names.len())).unwrap();
    }
    fn replay(&self, success: bool) -> Value {
        let output = self
            .command("664")
            .env("HEGEL_SEED", "999")
            .output()
            .unwrap();
        let data: Value = serde_json::from_slice(&fs::read(self.report()).unwrap()).unwrap();
        assert_eq!(output.status.code(), Some(i32::from(!success)), "{data}");
        assert_eq!(data["status"], if success { "passed" } else { "failed" });
        data
    }
}

#[test]
fn trusted_replay_requires_all_five_runs() {
    let f = Fixture::success();
    let data = f.replay(true);
    let runs = data["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 5);
    for (run, (suite, seed)) in runs.iter().zip([
        ("strict_text_properties", Some(664)),
        ("aggregate_properties", Some(664)),
        ("strict_text_properties", Some(665)),
        ("aggregate_properties", Some(665)),
        ("accepted_message_log", None),
    ]) {
        assert_eq!(run["suite"], suite);
        assert_eq!(run["seed"], json!(seed));
        assert_eq!(
            run["timeout_seconds"],
            if seed.is_some() { 240 } else { 720 }
        );
        assert_eq!(run["ok"], true);
        assert_eq!(run["status"], "passed");
        assert_eq!(run["exit"], 0);
        assert_eq!(run["reasons"], json!([]));
        let listing = fs::read_to_string(f.0.join(format!(
            "{suite}-{}.list",
            seed.map_or_else(String::new, |n| n.to_string())
        )))
        .unwrap();
        assert_eq!(
            run["cases"].as_object().unwrap().len(),
            listing.lines().count()
        );
    }
    let commands = fs::read_to_string(f.0.join("commands")).unwrap();
    for line in commands.lines().take(8) {
        assert!(line.starts_with("test --locked -p fleetiq-domain --test "));
    }
    assert!(commands.ends_with("test --locked -p fleetiq-postgres --test accepted_message_log -- --nocapture --test-threads=1 --ignored first_receipt_trace:: \n"));
}

#[test]
fn only_todays_successful_main_schedule_clears_the_audit() {
    let f = Fixture::new();
    f.tool("date", "echo 2026-12-19");
    f.tool("gh",r#"test "$1" = api && test "$2" = 'repos/stanimirivanov/fleetiq-platform/actions/workflows/nightly-models.yml/runs?event=schedule&branch=main&created=2026-12-19' || exit 2
test "$3" = --jq || exit 3
printf '%s\n' "$ROWS"
exit "$RESULT""#);
    let valid = "schedule\tmain\t2026-12-19T02:37:40Z\tsuccess";
    for (from, to, exit, success) in [
        ("", "", 0, true),
        (valid, "", 0, false),
        ("main", "topic", 0, false),
        ("schedule", "workflow_dispatch", 0, false),
        ("success", "failure", 0, false),
        ("success", "", 0, false),
        ("success", "cancelled", 0, false),
        ("19T", "18T", 0, false),
        ("", "", 1, false),
    ] {
        let output = Command::new("bash")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../nightly-models-audit.sh"
            ))
            .env("PATH", format!("{}:/usr/bin:/bin", f.0.display()))
            .env("ROWS", valid.replace(from, to))
            .env("RESULT", exit.to_string())
            .output()
            .unwrap();
        assert_eq!(output.status.success(), success, "{output:?}");
        if !success {
            assert!(String::from_utf8_lossy(&output.stderr).contains("@stanimirivanov"));
        }
    }
}

fn replace(f: &Fixture, path: &str, from: &str, to: &str) {
    let file = f.0.join(path);
    let original = fs::read_to_string(&file).unwrap();
    assert!(original.contains(from));
    fs::write(file, original.replacen(from, to, 1)).unwrap();
}

#[test]
fn rejects_wrong_settings_and_requires_actual_generation() {
    for (before, after) in [
        ("Some(664)", "Some(652)"),
        ("256 passing", "128 passing"),
        ("0 failing", "1 failing"),
        ("Error", "Warn"),
        ("print_blob: true", "print_blob: false"),
        ("generate phase", "shrink phase"),
        ("database: Disabled", "database: Default"),
        ("Generate, Target, Shrink", "Generate, Shrink"),
        ("backend: Default", "backend: Other"),
    ] {
        let f = Fixture::success();
        replace(&f, "strict_text_properties-664", before, after);
        let data = f.replay(false);
        assert_eq!(data["runs"][0]["ok"], false);
        assert_eq!(data["runs"][0]["reasons"], json!(["case_failed"]));
    }
}

#[test]
fn only_first_mismatch_and_reviewed_fields_are_published() {
    let f = Fixture::success();
    replace(
        &f,
        "accepted_message_log-",
        "\nok\n",
        r#"
FleetIQ mismatch {"step":3,"expected":{"retry_result":"already_present"},"observed":{"retry_result":"appended","password":"secret"}}
FleetIQ mismatch {"step":1,"expected":{},"observed":{}}
FAILED
"#,
    );
    let data = f.replay(false);
    assert_eq!(
        data["runs"][4]["cases"]["exact"]["mismatch"],
        json!({"step":3,"expected":{"retry_result":"already_present"},"observed":{"retry_result":"appended"}})
    );
    assert!(!data.to_string().contains("secret"));
}

#[test]
fn missing_case_fails_even_with_a_passing_summary() {
    let f = Fixture::success();
    let path = "aggregate_properties-665";
    let count = fs::read_to_string(f.0.join(format!("{path}.list")))
        .unwrap()
        .lines()
        .count();
    replace(&f, path, "test asset_equality", "missing asset_equality");
    let data = f.replay(false);
    assert_eq!(data["runs"][3]["ok"], false);
    assert_eq!(
        data["runs"][3]["cases"].as_object().unwrap().len(),
        count - 1
    );
}

#[test]
fn rejects_substitution_in_discovery_execution_or_both_for_either_suite() {
    for (suite, name) in [
        (
            "strict_text_properties-664",
            "valid_text_survives_construction_display_and_parsing",
        ),
        (
            "aggregate_properties-665",
            "asset_equality_ignores_identifier_order_but_reads_preserve_it",
        ),
    ] {
        for (discovery, execution) in [(true, false), (false, true), (true, true)] {
            let f = Fixture::success();
            if discovery {
                replace(&f, &format!("{suite}.list"), name, "private_unrelated_test");
            }
            if execution {
                replace(&f, suite, name, "private_unrelated_test");
            }
            let data = f.replay(false);
            assert!(!data.to_string().contains("private_unrelated_test"));
            let run = &data["runs"][if suite.starts_with("strict") { 0 } else { 3 }];
            let mut expected = Vec::new();
            if discovery {
                expected.push("discovery_mismatch");
            }
            if execution {
                expected.push("execution_mismatch");
            }
            assert_eq!(run["reasons"], json!(expected));
            assert_eq!(run["status"], "failed");
            assert_eq!(run["exit"], 0);
        }
    }
}

#[test]
fn duplicates_unexpected_and_ignored_cases_cannot_pass() {
    let suite = "aggregate_properties-664";
    for (path, before, after) in [
        (
            suite,
            "test asset_equality",
            "test unexpected ... ok\ntest asset_equality",
        ),
        (suite, "\nok\n", "\nignored\n"),
        (suite, "0 ignored;", "1 ignored;"),
        (
            suite,
            "test asset_equality",
            "test asset_equality_ignores_identifier_order_but_reads_preserve_it ... ok\ntest asset_equality",
        ),
        (
            "aggregate_properties-664.list",
            ": test\n",
            ": test\nasset_equality_ignores_identifier_order_but_reads_preserve_it: test\n",
        ),
    ] {
        let f = Fixture::success();
        replace(&f, path, before, after);
        let data = f.replay(false);
        assert_eq!(data["runs"][1]["ok"], false);
        let reason = match before {
            "0 ignored;" => "summary_mismatch",
            "\nok\n" => "case_failed",
            ": test\n" => "discovery_mismatch",
            _ => "execution_mismatch",
        };
        assert!(
            data["runs"][1]["reasons"]
                .as_array()
                .unwrap()
                .contains(&json!(reason))
        );
    }
}

#[test]
fn timeout_fails_the_verdict_but_runs_remaining_suites() {
    let f = Fixture::success();
    fs::write(f.0.join("timeout-first"), "").unwrap();
    let data = f.replay(false);
    assert_eq!(data["runs"][0]["exit"], 124);
    assert_eq!(
        data["runs"][0]["reasons"],
        json!(["execution_mismatch", "summary_mismatch", "nonzero_exit"])
    );
    assert_eq!(
        data["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|run| run["ok"].as_bool().unwrap())
            .collect::<Vec<_>>(),
        [false, true, true, true, true]
    );
    assert_eq!(data["runs"][4]["suite"], "accepted_message_log");
}

#[test]
fn independent_trace_oracle_checks_the_receipt_collision_and_negative_control() {
    for (from, to) in [
        ("already_present", "appended"),
        ("original_at_1000_ms", "absent"),
        ("identity_collision", "already_present"),
        ("FleetIQ control rejected", "unchecked"),
        ("\"step\":3", "\"step\":2"),
        ("retry_waiting", "committed"),
    ] {
        let f = Fixture::success();
        replace(&f, "accepted_message_log-", from, to);
        assert_eq!(f.replay(false)["runs"][4]["ok"], false);
    }
}

#[test]
fn failure_retains_only_the_blob_and_counts() {
    let f = Fixture::success();
    replace(
        &f,
        "strict_text_properties-664",
        "256 passing, 0 failing, and 0 invalid test cases",
        r#"1 passing, 1 failing, and 0 invalid test cases
thread 'example' panicked at secret-path:1:5:
postgresql://not-for-upload@example.invalid
    #[hegel::reproduce_failure("AXicY2VgYGBkYGEEUgaoTAYuEIsJAAg9AH8=")]
FAILED"#,
    );
    let data = f.replay(false);
    let case = &data["runs"][0]["cases"]["valid_text_survives_construction_display_and_parsing"];
    assert_eq!(case["passing"], 1);
    assert_eq!(
        case["reproduce_failure"],
        "AXicY2VgYGBkYGEEUgaoTAYuEIsJAAg9AH8="
    );
    assert!(!data.to_string().contains("secret"));
    assert!(!data.to_string().contains("postgresql"));
}

#[test]
fn unavailable_cargo_is_not_run_and_has_no_exit_code() {
    let f = Fixture::new();
    fs::remove_file(f.0.join("cargo")).unwrap();
    let output = f.command("664").env("PATH", &f.0).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let data: Value = serde_json::from_slice(&fs::read(f.report()).unwrap()).unwrap();
    assert_eq!(data["status"], "failed");
    let runs = data["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 5);
    for run in runs {
        assert_eq!(run.get("exit"), Some(&Value::Null));
        assert_eq!(run["status"], "not-run");
        assert_eq!(run["phase"], "discovery");
        assert_eq!(run["reasons"], json!(["launch_failed"]));
    }
}

#[test]
fn terminated_and_oversized_executions_have_no_exit_code() {
    for (command, reason) in [
        ("kill -TERM $$", "signal"),
        ("exec head -c 8388609 /dev/zero", "output_limit"),
    ] {
        let f = Fixture::success();
        replace(&f, "cargo", "exit 124", command);
        fs::write(f.0.join("timeout-first"), "").unwrap();
        let data = f.replay(false);
        let run = &data["runs"][0];
        assert_eq!(run.get("exit"), Some(&Value::Null));
        assert_eq!(run["status"], "failed");
        assert_eq!(run["phase"], "execution");
        assert_eq!(run["reasons"], json!([reason]));
        assert_eq!(data["runs"][4]["ok"], true);
    }
}
