"""Contract checks at the nightly runner's output and command boundaries."""

from pathlib import Path
import runpy
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "nightly-models.py"
nightly = runpy.run_path(SCRIPT)


class Evidence(unittest.TestCase):
    def test_requires_resolved_settings_and_actual_trials(self):
        output = """test example ... Hegel exploration Settings { test_cases: 256, verbosity: Normal, nondeterminism_strictness: Error, seed: Some(664), derandomize: false, database: Disabled, database_key: None, unbounded_choices: false, suppress_health_check: [], phases: [Generate, Target, Shrink], report_multiple_failures: false, stop_on_first_failure: true, show_statistics: true, print_blob: true, backend: Default }
    - 256 passing, 0 failing, and 0 invalid test cases
  - Stopped because settings.test_cases=256
ok
"""
        evidence = nightly["property_evidence"]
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
    def test_bad_seed_and_untrusted_events_fail_before_execution(self):
        import os
        import subprocess
        import sys
        import tempfile

        with tempfile.TemporaryDirectory() as root:
            report = Path(root) / "target/nightly-models/report.json"
            report.parent.mkdir(parents=True)
            for seed, ref, event in (("0", "main", "workflow_dispatch"), ("006", "main", "workflow_dispatch"),
                                     ("4294967295", "main", "workflow_dispatch"),
                                     ("664", "untrusted", "workflow_dispatch"), ("664", "main", "pull_request")):
                report.write_text("stale")
                result = subprocess.run([sys.executable, SCRIPT, "run", seed], cwd=root,
                                        env=dict(os.environ, GITHUB_ACTIONS="true", GITHUB_REF="refs/heads/" + ref,
                                                 GITHUB_EVENT_NAME=event, GITHUB_REPOSITORY="stanimirivanov/fleetiq-platform"),
                                        capture_output=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(report.exists())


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
        import json
        states = [{"phase": phase, "receipt": "absent", "first_result": "pending", "retry": "exact",
                   "retry_result": "pending"} for phase in ("initial", "first_parked", "retry_waiting")]
        states.append({"phase": "committed", "receipt": "original_at_1000_ms", "retry": "exact",
                       "first_result": "appended", "retry_result": "already_present"})
        output = ("test first_receipt_trace::replays_contested_exact_first_receipt ... "
                  f"first receipt trace (exact): {json.dumps(states)} in 148ms\nok\n")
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
