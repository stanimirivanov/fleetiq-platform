"""Contract checks at the nightly runner's output and command boundaries."""

import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "nightly-models.py"
nightly = runpy.run_path(SCRIPT)

PROPERTY = """test example ... Hegel exploration Settings { test_cases: 256, verbosity: Normal, nondeterminism_strictness: Error, seed: Some(664), derandomize: false, database: Disabled, database_key: None, unbounded_choices: false, suppress_health_check: [], phases: [Generate, Target, Shrink], report_multiple_failures: false, stop_on_first_failure: true, show_statistics: true, print_blob: true, backend: Default }
    - 256 passing, 0 failing, and 0 invalid test cases
  - Stopped because settings.test_cases=256
ok
"""


def exact_trace():
    states = [{"phase": phase, "receipt": "absent", "first_result": "pending", "retry": "exact",
               "retry_result": "pending"} for phase in ("initial", "first_parked", "retry_waiting")]
    states.append({"phase": "committed", "receipt": "original_at_1000_ms", "retry": "exact",
                   "first_result": "appended", "retry_result": "already_present"})
    return ("test first_receipt_trace::replays_contested_exact_first_receipt ... "
            f"first receipt trace (exact): {json.dumps(states)} in 148ms\nok\n")


class Evidence(unittest.TestCase):
    def test_requires_resolved_settings_and_actual_trials(self):
        output = PROPERTY
        evidence = nightly["property_evidence"]
        self.assertTrue(evidence(output, 664)["example"]["ok"])
        self.assertEqual(evidence(output, 664)["example"]["passing"], 256)
        for before, after in (("Some(664)", "Some(652)"), ("256 passing", "128 passing"),
                              ("Error", "Warn"), ("print_blob: true", "print_blob: false")):
            with self.subTest(before=before):
                self.assertFalse(evidence(output.replace(before, after), 664)["example"]["ok"])

    def test_only_project_model_values_from_the_first_mismatch(self):
        output = """test first_receipt_trace::replays_contested_exact_first_receipt ... Error: model mismatch at step 3: expected {"retry_result":"already_present"}, observed {"retry_result":"appended","password":"secret"}
model mismatch at step 1: expected {}, observed {}
FAILED
"""
        result = nightly["trace_evidence"](output)["exact"]
        self.assertFalse(result["ok"])
        self.assertEqual(result["mismatch"], {"step": 3, "expected": {"retry_result": "already_present"},
                                              "observed": {"retry_result": "appended"}})
        self.assertNotIn("secret", str(result))


class Replay(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.report = self.root / "target/nightly-models/report.json"
        self.report.parent.mkdir(parents=True)
        for name, body in (("git", "echo " + "a" * 40), ("timeout", """
echo "$@" >> commands
if [ -f timeout-first ] && [ "${9}-$FLEETIQ_HEGEL_SEED" = strict_text_properties-664 ]; then
    exit 124
fi
case "$7" in
    fleetiq-domain) cat "${9}-$FLEETIQ_HEGEL_SEED" ;;
    fleetiq-postgres) cat "${9}" ;;
    *) exit 2 ;;
esac
""")):
            binary = self.root / name
            binary.write_text("#!/bin/sh\n" + body)
            binary.chmod(0o700)

    def invoke(self, seed="664", ref="main", event="workflow_dispatch"):
        return subprocess.run([sys.executable, SCRIPT, "run", seed], cwd=self.root,
                              env=dict(os.environ, PATH=str(self.root) + os.pathsep + os.environ["PATH"],
                                       GITHUB_ACTIONS="true", GITHUB_REF="refs/heads/" + ref,
                                       GITHUB_SHA="a" * 40, GITHUB_EVENT_NAME=event,
                                       GITHUB_REPOSITORY="stanimirivanov/fleetiq-platform"),
                              capture_output=True, text=True)

    def test_linked_parents_cannot_redirect_cleanup_or_writes(self):
        self.prepare_success()
        self.report.parent.rmdir()
        for parent in ("target", "target/nightly-models"):
            with self.subTest(parent=parent), tempfile.TemporaryDirectory() as root:
                link = self.root / parent
                link.rmdir()
                link.symlink_to(root, target_is_directory=True)
                sentinel = Path(root) / self.report.relative_to(link)
                sentinel.parent.mkdir(exist_ok=True)
                sentinel.write_text("untouched")
                for seed in ("0", "664"):
                    result = self.invoke(seed)
                    self.assertTrue(sentinel.exists())
                    self.assertEqual(sentinel.read_text(), "untouched")
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("Unsafe report directory", result.stderr)
                link.unlink()
                self.report.parent.mkdir(parents=True)

    def test_bad_seed_and_untrusted_events_fail_before_execution(self):
        for seed, ref, event in (("0", "main", "workflow_dispatch"), ("006", "main", "workflow_dispatch"),
                                 ("4294967295", "main", "workflow_dispatch"),
                                 ("664", "untrusted", "workflow_dispatch"), ("664", "main", "pull_request")):
            self.report.write_text("stale")
            result = self.invoke(seed, ref, event)
            self.assertNotEqual(result.returncode, 0)
            expected = ("Expected trusted main schedule or replay" if seed == "664"
                        else "Expected a decimal base seed in 1..4294967294")
            self.assertEqual(result.stderr.strip(), expected)
            self.assertFalse(self.report.exists())
            self.assertFalse((self.root / "commands").exists())

    def prepare_success(self):
        for seed in (664, 665):
            for suite, count in (("strict_text_properties", 5), ("aggregate_properties", 7)):
                output = "".join(PROPERTY.replace("example", name).replace("664", str(seed))
                                 for name in "abcdefg"[:count])
                (self.root / f"{suite}-{seed}").write_text(
                    output + f"test result: ok. {count} passed; 0 failed; 0 ignored;\n")
        exact = exact_trace()
        conflict = exact.replace("exact_first", "conflicting_first").replace("exact", "conflict")
        control = exact.replace("replays_contested_exact_first_receipt", "rejects_incorrect_contested_retry_outcome")
        mismatch = ('negative control rejected: model mismatch at step 3: expected '
                    '{"retry_result":"already_present"}, observed {"retry_result":"appended"}\n')
        (self.root / "accepted_message_log").write_text(
            exact + conflict.replace("already_present", "identity_collision") + control.replace("ok\n", mismatch + "ok\n")
            + "test result: ok. 3 passed; 0 failed; 0 ignored;\n")

    def test_trusted_replay_requires_all_five_runs(self):
        self.prepare_success()
        result = self.invoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads(self.report.read_text())
        self.assertEqual(report["status"], "passed")
        self.assertEqual([(run["suite"], run["seed"], len(run["cases"])) for run in report["runs"]], [
            ("strict_text_properties", 664, 5), ("aggregate_properties", 664, 7),
            ("strict_text_properties", 665, 5), ("aggregate_properties", 665, 7),
            ("accepted_message_log", None, 3)])
        self.assertTrue(all(run["ok"] for run in report["runs"]))
        commands = (self.root / "commands").read_text().splitlines()
        for command in commands[:4]:
            self.assertIn("240 cargo test --locked -p fleetiq-domain", command)
        self.assertIn("720 cargo test --locked -p fleetiq-postgres", commands[-1])
        self.assertTrue(commands[-1].endswith("--ignored first_receipt_trace::"))

    def test_missing_case_fails_even_with_a_passing_summary(self):
        self.prepare_success()
        output = self.root / "aggregate_properties-665"
        output.write_text(output.read_text().replace("test g ...", "missing ..."))
        self.assertEqual(self.invoke().returncode, 1)
        report = json.loads(self.report.read_text())
        self.assertEqual(report["status"], "failed")
        self.assertEqual(len(report["runs"][3]["cases"]), 6)
        self.assertFalse(report["runs"][3]["ok"])

    def test_timeout_preserves_failure_and_runs_remaining_suites(self):
        self.prepare_success()
        (self.root / "timeout-first").touch()
        self.assertEqual(self.invoke().returncode, 1)
        report = json.loads(self.report.read_text())
        self.assertEqual(report["status"], "failed")
        self.assertEqual(report["runs"][0]["exit"], 124)
        self.assertEqual([run["ok"] for run in report["runs"]], [False, True, True, True, True])
        self.assertEqual(report["runs"][-1]["suite"], "accepted_message_log")


class Audit(unittest.TestCase):
    def test_only_a_successful_schedule_from_today_on_main_counts(self):
        scheduled = {"head_branch": "main", "event": "schedule", "conclusion": "success",
                     "created_at": "2026-12-19T02:37:40Z"}
        check = nightly["scheduled_success"]
        self.assertTrue(check([scheduled], "2026-12-19"))
        self.assertFalse(check([], "2026-12-19"))
        for change in ({"head_branch": "topic"}, {"event": "workflow_dispatch"},
                       {"conclusion": "failure"}, {"conclusion": None}, {"conclusion": "cancelled"},
                       {"created_at": "2026-12-18T02:37:40Z"}):
            self.assertFalse(check([scheduled | change], "2026-12-19"))


class Witnesses(unittest.TestCase):
    def test_exact_trace_must_preserve_the_original_receipt(self):
        output = exact_trace()
        evidence = nightly["trace_evidence"]
        self.assertTrue(evidence(output)["exact"]["ok"])
        self.assertFalse(evidence(output.replace("already_present", "appended"))["exact"]["ok"])
        self.assertFalse(evidence(output.replace("original_at_1000_ms", "absent"))["exact"]["ok"])

    def test_failure_retains_the_blob_without_the_panic(self):
        output = """test example ... Hegel exploration Settings {}
thread 'example' panicked at secret-path:1:5:
postgresql://not-for-upload@example.invalid
    - 1 passing, 1 failing, and 0 invalid test cases
    #[hegel::reproduce_failure("AXicY2VgYGBkYGEEUgaoTAYuEIsJAAg9AH8=")]
FAILED
"""
        case = nightly["property_evidence"](output, 664)["example"]
        self.assertFalse(case["ok"])
        self.assertEqual(case["reproduce_failure"], "AXicY2VgYGBkYGEEUgaoTAYuEIsJAAg9AH8=")
        self.assertEqual(case["passing"], 1)
        self.assertNotIn("secret", str(case))
        self.assertNotIn("postgresql", str(case))
