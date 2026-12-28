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
