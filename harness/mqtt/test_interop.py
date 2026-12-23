"""Regression controls against the same evidence checks used by the live drill."""
import json
from pathlib import Path
import unittest

from interop import check_inspect, check_response

EVENT = json.loads((Path(__file__).resolve().parents[2] /
                    "contracts/mqtt/v1/examples.json").read_text())["events"]["A"]


class InteropTests(unittest.TestCase):
    def snapshot(self):
        package = dict(package_id="synthetic.mqtt-gateway", package_version="1")
        frame = dict(**package, message_id=EVENT["message_id"], received_at_ms=42,
                     processing="decoded", observation_count=1)
        source = dict(**package, endpoint_id="gateway", signal_id="count")
        return dict(frames=[frame], sources=[source])

    def test_forbidden_response_must_not_disclose_diagnostics(self):
        problem = dict(type="urn:fleetiq:problem:forbidden", title="Access denied", status=403)
        check_response(403, 403, "no-store", problem)
        snapshot = self.snapshot()
        check_inspect(snapshot, EVENT, 42)
        for leaked in (snapshot, dict(**problem, ingestion=snapshot)):
            with self.assertRaisesRegex(SystemExit, "forbidden"):
                check_response(403, 403, "no-store", leaked)

    def test_missing_observation_fails_even_with_correct_message_and_source(self):
        snapshot = self.snapshot()
        frame = snapshot["frames"][0]
        check_inspect(snapshot, EVENT, 42)
        frame["observation_count"] = 0
        with self.assertRaisesRegex(SystemExit, "Inspect"):
            check_inspect(snapshot, EVENT, 42)

    def test_receipt_requires_the_full_match_on_both_protocols(self):
        from ingest import RECEIPT, check_receipt, field

        for version in ("3.1.1", "5.0"):
            prefix = field(RECEIPT) + b"\0\1" + (b"\0" if version == "5.0" else b"")
            valid = prefix + bytes.fromhex(EVENT["matching_receipt"])
            self.assertEqual(check_receipt((0x32, valid), version, EVENT), b"\0\1")
            for packet in [(0x40, b"\0\1"), (0x32, valid[:-1]), (0x33, valid),
                           (0x32, valid[:-1] + b"\0"),
                           (0x32, field(RECEIPT) + b"\0\0" + valid[len(field(RECEIPT)) + 2:]),
                           (0x32, prefix + b"\0" + bytes.fromhex(EVENT["matching_receipt"]))]:
                with self.assertRaisesRegex(SystemExit, "receipt"):
                    check_receipt(packet, version, EVENT)

    def test_retry_rejects_reused_packet_id_or_altered_frame(self):
        from simulator import check_publish
        from ingest import UP, field

        for version in ("3.1.1", "5.0"):
            prefix = field(UP) + b"\0\3" + (b"\0" if version == "5.0" else b"")
            valid = prefix + bytes.fromhex(EVENT["payload"])
            check_publish((0x32, valid), version, EVENT, 2)
            for packet in [(0x3a, valid), (0x32, valid[:-1]), (0x32, valid.replace(b"\0\3", b"\0\2"))]:
                with self.assertRaisesRegex(SystemExit, "PUBLISH"):
                    check_publish(packet, version, EVENT, 2)
