"""Deterministic wire and JSON checks for the opt-in recovery workload."""
from contextlib import redirect_stdout
import hashlib
import io
import json
from pathlib import Path
import socket
import tempfile
import unittest
from unittest.mock import patch

import recovery


class Recovery(unittest.TestCase):
    def setUp(self):
        disk = self.enterContext(tempfile.TemporaryDirectory())
        self.spool = recovery.Spool(Path(disk))
        self.client, self.peer = map(self.enterContext, socket.socketpair())
        self.client.settimeout(1)
        payload = self.spool.payload(5)
        body = (recovery.lab.field(recovery.lab.RECEIPT) + bytes.fromhex("0001 00 0101")
                + payload[1:17] + hashlib.sha256(payload).digest())
        self.receipt = bytes((0x32, len(body))) + body
        self.puback = bytes.fromhex("40 02 0006")

    def test_discarded_match_a_fraction_over_budget_fails_and_reports(self):
        self.peer.sendall(self.puback + self.receipt)
        output = io.StringIO()
        with redirect_stdout(output), self.assertRaises(TimeoutError), self.spool.report((32, 52)):
            self.spool.phase = "barrier"
            with patch("time.monotonic_ns", return_value=0):
                self.spool.send(self.client, 5)
            # The two reads and ACK start on time. ACK completion crosses the deadline.
            with patch("time.monotonic_ns", side_effect=[0, 0, 0, 10_000_100_000]):
                self.spool.confirm(self.client, 5, drop=True)
        record = json.loads(output.getvalue())
        self.assertEqual(record["failed_phase"], "barrier")
        self.assertEqual(record["outstanding"], [5])
        self.assertEqual(record["late_receipts"], [5])
        self.assertEqual(record["wire_attempts"][0]["elapsed_ns"], 10_000_100_000)

    def test_expired_offline_attempt_reports_missing_receipt_without_waiting_again(self):
        self.peer.sendall(self.puback)
        output = io.StringIO()
        with redirect_stdout(output), self.assertRaises(TimeoutError), self.spool.report((32, 52)):
            self.spool.phase = "restart"
            with patch("time.monotonic_ns", return_value=0):
                self.spool.send(self.client, 5)
            with patch("time.monotonic_ns", return_value=10_000_100_000):
                self.spool.confirm(self.client, 5)
        record = json.loads(output.getvalue())
        self.assertEqual(record["failed_phase"], "restart")
        self.assertEqual(record["missed_budgets"], [5])
        self.assertEqual(record["late_receipts"], [])
        self.assertEqual(record["outstanding"], [5])
        self.assertEqual(record["wire_attempts"][0]["outcome"], "timeout")

    def test_receipt_before_puback_and_reverse_on_retry(self):
        self.peer.sendall(self.receipt + self.puback + self.puback + self.receipt)
        output = io.StringIO()
        with redirect_stdout(output), self.spool.report((32, 52)):
            self.spool.exchange(self.client, 5, drop=True)
            self.assertEqual(self.spool.pending(sent_only=True), [5])
            self.spool.exchange(self.client, 5)
        record = json.loads(output.getvalue())
        self.assertEqual(record["outstanding"], [])
        self.assertEqual([a["outcome"] for a in record["wire_attempts"]], ["discarded", "matched"])

    def test_disconnect_reports_only_the_failed_phase_and_safe_identifiers(self):
        self.peer.sendall(self.puback)
        self.peer.shutdown(socket.SHUT_WR)
        output = io.StringIO()
        with redirect_stdout(output), self.assertRaises(SystemExit), self.spool.report((32, 52)):
            self.spool.phase = "reconciliation"
            self.spool.exchange(self.client, 5)
        record = json.loads(output.getvalue())
        self.assertEqual(record["failed_phase"], "reconciliation")
        self.assertEqual(record["outstanding_ids"], [
            "mqtt.v1.4519ddb84f9b35af8e623f8047111d27c363e5a40b01a97519d23c8d082ba1d0"])
        self.assertEqual(record["missed_budgets"], [])
        self.assertNotIn(self.spool.payload(5).hex(), output.getvalue())
