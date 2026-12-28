from contextlib import redirect_stdout
import io
import json
import unittest

from canrover import cbor
from qualification_faults import verify_release
from qualification_inspect import verify_voltage
from qualification_profile import CASES, verify_observations, verify_sender, verify_snapshots
from qualify import attempt, outcome


class QualificationTests(unittest.TestCase):
    def test_receipt_and_matching_durable_cursors_are_both_required(self):
        journal = dict(version="canrover-qualification-v1", b=412,
                       e=dict(next=1131, rows=[]), t=dict(next=17104, rows=[]))
        result = dict(status="complete", accepted=5)
        case = CASES["live-first"]
        verify_sender(case, result, journal)
        for incomplete in (dict(result, accepted=4), dict(result, status="incomplete")):
            with self.assertRaisesRegex(SystemExit, "receipt"):
                verify_sender(case, incomplete, journal)
        with self.assertRaisesRegex(SystemExit, "journal"):
            verify_sender(case, result, dict(journal, t=dict(next=17104, rows=[[412, "change"]])))

    def test_battery_revision_requires_exactly_one_observation_per_non_null_output(self):
        counts = "412|17101|1|11|11|11\n412|17102|1|21|21|21\n412|17103|1|2|2|2"
        verify_observations(CASES["live-first"], counts)
        for duplicate in ("21|22|21", "22|22|22", "21|21|20"):
            with self.assertRaisesRegex(SystemExit, "observation"):
                verify_observations(CASES["live-first"], counts.replace("21|21|21", duplicate))

    def test_explicit_null_and_quality_in_a_sparse_batch(self):
        self.assertEqual(cbor([[2, 5000, None, 3]]),
                         bytes.fromhex("818402191388f603"))

    def test_missing_or_unrelated_inspect_evidence_does_not_prove_battery_attribution(self):
        at = "1798106400000"
        source = dict(message_id="winner", protocol_package_id="canrover.fms", protocol_package_version="1",
                      output_index=1, device_asset_id="asset-01", endpoint_id="a1", signal_id="battery.voltage",
                      device_recorded_at_ms=at, received_at_ms="1798106500000")
        change = dict(tenant_id="tenant-a", asset_id="original", property_id="voltage", property_version=1,
                      binding_id="first", binding_revision="1", quality="good", source_unit="V",
                      event_time_basis="device_recorded", event_at_ms=at, first_resolution_effective_at_ms=at,
                      value=dict(kind="decimal", value="51.1200"), source=source)
        current = dict(items=[dict(change=change)])
        history = dict(changes=[change], next_after=None)
        args = ("original", "first", 1, at, "winner", "1798106500000")
        verify_voltage(*args, current, history)
        for incomplete in ({}, dict(changes=[]), dict(changes=[change, change])):
            with self.assertRaisesRegex(SystemExit, "Inspect"):
                verify_voltage(*args, current, incomplete)
        for wrong in (dict(binding_revision="2"), dict(asset_id="other"),
                      dict(source=dict(source, output_index=2049)), dict(source=dict(source, message_id="other"))):
            drift = change | wrong
            with self.assertRaisesRegex(SystemExit, "Inspect"):
                verify_voltage(*args, dict(items=[dict(change=drift)]), dict(changes=[drift], next_after=None))

    def test_puback_alone_cannot_release_the_sender(self):
        for outcome in ("interrupted", "drop", "wrong-digest"):
            verify_release(outcome, "pending")
            with self.assertRaisesRegex(SystemExit, "premature"):
                verify_release(outcome, "accepted")
        verify_release("forward", "accepted")
        with self.assertRaisesRegex(SystemExit, "missing receipt"):
            verify_release("forward", "pending")

    def test_equal_counts_cannot_replace_the_last_metadata_or_shutdown(self):
        with self.assertRaisesRegex(SystemExit, "metadata"):
            verify_snapshots("live-first", "status|00\nstatus|00\nstatus|00")

    def test_only_clean_complete_runs_can_produce_a_passing_case(self):
        report = io.StringIO()
        with redirect_stdout(report), self.assertRaises(RuntimeError):
            with outcome("5.0", "live-first"):
                raise RuntimeError("private connection detail")
        self.assertEqual(json.loads(report.getvalue()),
                         dict(version="5.0", scenario="live-first", status="incomplete", cleanup="unconfirmed"))

    def test_candidate_cannot_be_green_after_a_cleaned_up_case_fails(self):
        report = io.StringIO()
        with redirect_stdout(report), outcome("5.0", "journal-replay"), attempt():
            verify_sender(CASES["journal-replay"], dict(status="complete", accepted=7), {})
        record = json.loads(report.getvalue())
        self.assertEqual(record["status"], "failed")
        self.assertEqual(record["cleanup"], "passed")
        self.assertNotIn("receipts", record)

    def test_rollback_requires_the_same_private_broker_to_be_stopped(self):
        from unittest.mock import Mock, call
        from qualification_faults import fence

        for running, stopped in (("", ""), ("broker-a", ""), ("broker-a", "other"), ("a\nb", "a\nb")):
            with self.assertRaisesRegex(SystemExit, "broker"):
                fence(Mock(side_effect=[running, "", stopped]))
        compose = Mock(side_effect=["broker-a", "", "broker-a"])
        fence(compose)
        self.assertEqual(compose.call_args_list, [
            call("ps", "-q", "--status", "running", "broker"),
            call("stop", "broker"),
            call("ps", "-aq", "--status", "exited", "broker")])

    def test_live_revocation_is_distinct_from_fenced_rollback(self):
        for name in ("boot-faults", "offline-application"):
            report = io.StringIO()
            with redirect_stdout(report), outcome("3.1.1", name):
                pass
            record = json.loads(report.getvalue())
            if name == "boot-faults":
                self.assertNotIn("rollback", record)
                self.assertEqual(record["revocation"], "denied")
            else:
                self.assertEqual(record["rollback"], "broker-stopped-route-retired-work-drained")

    def test_sender_failure_statuses_are_sanitized_and_fatal_to_the_matrix(self):
        import qualify
        from contextlib import nullcontext
        from unittest.mock import patch

        def run(*_):
            with attempt():
                result = qualify.sender_result(code, raw)
                verify_sender(CASES["live-first"], result, {})

        for code, raw, expected, check in (
                (3, b'{"status":"incomplete","accepted":2}', "incomplete", "sender incomplete"),
                (130, b'{"status":"cancelled","accepted":0}', "incomplete", "sender cancelled"),
                (3, b'{"status":"quarantined","accepted":0}', "failed", "unexpected sender quarantine"),
                (3, b'{"status":"complete","accepted":5}', "failed", "sender exit"),
                (0, b'{"status":"incomplete","accepted":2}', "failed", "sender exit"),
                (0, b'{"status":"complete","accepted":4}', "failed", "receipt"),
                (3, b'{"status":"incomplete","accepted":false}', "failed", "malformed"),
                (3, b'{"status":"private","accepted":1}', "failed", "malformed"),
                (2, b"private detail", "failed", "malformed")):
            report = io.StringIO()
            with (self.subTest(code=code, raw=raw), redirect_stdout(report),
                  patch.object(qualify, "manifest", return_value={}),
                  patch.object(qualify, "simulator", return_value=nullcontext()),
                  patch.object(qualify, "run", run), self.assertRaisesRegex(SystemExit, "matrix")):
                qualify.qualify(None)
            cases = [json.loads(line) for line in report.getvalue().splitlines()[1:]]
            self.assertEqual(len(cases), 10)
            for record in cases:
                self.assertEqual(record["status"], expected)
                self.assertIn(check, record["check"])
                self.assertEqual(record["cleanup"], "passed")
            self.assertNotIn("private", report.getvalue())

    def test_only_the_same_clean_checkout_and_staged_inputs_can_pass(self):
        import qualify
        from contextlib import nullcontext
        from pathlib import Path
        from unittest.mock import patch

        root = Path(qualify.__file__).resolve().parents[2]

        def git(_label, command, **kwargs):
            if "--show-toplevel" in command:
                return str(root / "elsewhere" if change == "checkout" else root)
            if "--verify" in command:
                return "new" if finished and change == "head" else "runner"
            if "status" in command:
                self.assertNotIn("--", command)
                if change == "dirty" or (finished and change == "edit"):
                    return "?? private-file"
            if "diff" in command and finished and change == "runtime":
                raise SystemExit("platform source failed")
            if "rev-parse" in command:
                return "new" if finished and change == "profile" else "profile"
            return ""

        def opened(path, mode):
            changed = finished and path.name == change
            return io.BytesIO(b"altered" if changed else b"original")

        def run(*_):
            nonlocal finished
            finished = True
            return "component"

        for change in ("dirty", "checkout", "edit", "head", "runtime", "profile",
                       "fleetiq-protocol-decode", "fleetiq_canrover.wasm"):
            finished = False
            report = io.StringIO()
            with (self.subTest(change=change), redirect_stdout(report),
                  patch.object(qualify, "run_quiet", git), patch.object(Path, "open", opened),
                  patch.object(Path, "cwd", return_value=root),
                  patch.object(qualify, "simulator", return_value=nullcontext()),
                  patch.object(qualify, "run", run), self.assertRaises(SystemExit)):
                qualify.qualify(root)
            self.assertEqual(finished, change not in ("dirty", "checkout"))
            self.assertNotIn("private-file", report.getvalue())
            self.assertNotIn("cleanup passed", report.getvalue())
