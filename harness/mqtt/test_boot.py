"""Negative controls at the same boundaries as the live CANRover drill."""
import unittest

from boot import check_receipt
from fms import ACK
from ingest import field


class BootTests(unittest.TestCase):
    def test_only_a_single_live_accepted_boot_receipt_matches(self):
        accepted = bytes.fromhex(
            "a3626d746361636b6270768201006461636b738185616519019c19046968616363657074656450"
            "5becc32e691fe8edfcb53cc772ad56d8")
        for version in ("3.1.1", "5.0"):
            prefix = field(ACK) + b"\0\1" + (b"\0" if version == "5.0" else b"")
            valid = prefix + accepted
            self.assertEqual(check_receipt((0x32, valid), version), b"\0\1")
            for packet in ((0x40, b"\0\1"), (0x33, valid), (0x30, valid),
                           (0x32, valid.replace(b"ack", b"evt", 1)),
                           (0x32, valid.replace(b"\x19\x04\x69", b"\x19\x04\x68")),
                           (0x32, valid[:-1] + b"\0"), (0x32, valid + b"\0")):
                with self.assertRaisesRegex(SystemExit, "receipt"):
                    check_receipt(packet, version)

    def test_subscriber_inventory_rejects_grants_without_literal_subscription_or_default_denial(self):
        from pathlib import Path
        import json
        import tempfile
        from boot import inventory
        from fms import grants

        with tempfile.TemporaryDirectory() as directory:
            lab = Path(directory)
            grants(lab)
            policy = json.loads((lab / "acl").read_text())
            self.assertEqual(len(inventory(policy)), 18)
            policy["defaultACLAccess"]["subscribe"] = True
            with self.assertRaisesRegex(SystemExit, "ACL"):
                inventory(policy)
            grants(lab, revoke=True)
            with self.assertRaisesRegex(SystemExit, "ACL"):
                inventory(json.loads((lab / "acl").read_text()))

    def test_exact_boot_frame_required_on_each_clean_attempt(self):
        import socket
        from boot import relay_boot
        from canrover import RECORDS
        from fms import PREFIX

        for version in ("3.1.1", "5.0"):
            props = b"\0" if version == "5.0" else b""
            body = field(PREFIX + "evt") + b"\0\2" + props + bytes.fromhex(RECORDS[4]["publish_cbor_hex"])
            frame = bytes([0x32, 0x80 | len(body) % 128, 1]) + body
            for packet in (frame, b"\x33" + frame[1:], frame[:-1] + b"\xff", b"\x32\x80\x80"):
                sender, relay = socket.socketpair()
                broker, peer = socket.socketpair()
                with sender, relay, broker, peer:
                    relay.settimeout(1)
                    peer.settimeout(1)
                    sender.sendall(packet)
                    if packet == frame:
                        relay_boot(relay, broker, version)
                        broker.shutdown(socket.SHUT_WR)
                        with peer.makefile("rb") as stream:
                            self.assertEqual(stream.read(len(packet) + 1), packet)
                    else:
                        with self.assertRaisesRegex(SystemExit, "PUBLISH"):
                            relay_boot(relay, broker, version)

    def test_correct_record_with_a_changed_sequence_cannot_prove_durable_retry(self):
        from boot import check_state
        from canrover import RECORDS

        saved = dict(version="canrover-boot-v1", binding="a" * 64, outcome=None,
                     pending=dict(ring="e", b=412, sq=1129, record=RECORDS[4]["publish_cbor_hex"],
                                  digest="5becc32e691fe8edfcb53cc772ad56d8"))
        check_state(saved, "a" * 64, "pending")
        saved["pending"]["sq"] += 1
        with self.assertRaisesRegex(SystemExit, "checkpoint"):
            check_state(saved, "a" * 64, "pending")

    def test_interrupted_drill_requests_graceful_subscriber_shutdown(self):
        import sys
        from boot import subscriber
        from ingest import expect_line

        child = """import signal, sys
signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
print('ready', flush=True)
signal.pause()"""
        with self.assertRaisesRegex(RuntimeError, "interrupted"):
            with subscriber([sys.executable, "-Ic", child], {}, None) as live:
                expect_line(live.stdout, b"ready")
                raise RuntimeError("interrupted")
        self.assertEqual(live.returncode, 0)
