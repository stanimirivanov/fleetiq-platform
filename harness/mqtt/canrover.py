"""Offline conformance checks for the pinned synthetic CANRover examples only."""

import json
import struct
import unittest
from copy import deepcopy
from hashlib import sha256
from pathlib import Path

PROFILE = Path(__file__).resolve().parents[2] / "contracts/mqtt/canrover/v1"


def fixture(name, expected_hash):
    raw = (PROFILE / name).read_bytes()
    if sha256(raw).hexdigest() != expected_hash:
        raise ValueError(f"{name} differs from the reviewed pin")
    return json.loads(raw)


VECTORS = fixture("canrover-receipt-v1-vectors.json",
                  "42e8eb66623b4d65c258371a09e95767adf875b35a938085dd14c299fa70bdcd")
STORED = fixture("canrover-stored-recovery-v1-vector.json",
                 "3d48bd351b078dc50728ce25bcd9a4ffa9cf65475d34301d36844a9e92d502a6")
RECORDS = VECTORS["records"]


def head(major, value):
    if value < 24:
        return bytes([major << 5 | value])
    for additional, width in enumerate((1, 2, 4, 8), 24):
        if value < 1 << (width * 8):
            return bytes([major << 5 | additional]) + value.to_bytes(width, "big")
    raise ValueError("integer outside fixture range")


def cbor(value):
    """Encode the deterministic CBOR subset used by the typed examples."""
    if value is None:
        return b"\xf6"
    if isinstance(value, bool):
        return b"\xf5" if value else b"\xf4"
    if isinstance(value, int):
        return head(0, value) if value >= 0 else head(1, -1 - value)
    if isinstance(value, float):
        for tag, fmt in ((0xf9, ">e"), (0xfa, ">f"), (0xfb, ">d")):
            packed = struct.pack(fmt, value)
            if struct.unpack(fmt, packed)[0] == value:
                return bytes([tag]) + packed
    if isinstance(value, bytes):
        return head(2, len(value)) + value
    if isinstance(value, str):
        data = value.encode()
        return head(3, len(data)) + data
    if isinstance(value, list):
        return head(4, len(value)) + b"".join(map(cbor, value))
    if isinstance(value, dict):
        return head(5, len(value)) + b"".join(
            cbor(key) + cbor(value[key]) for key in sorted(value, key=cbor)
        )
    raise TypeError(type(value))


def typed_record(display):
    record = deepcopy(display)
    if record["mt"] == "tlm":
        for source in record["p"]:
            for frame in source["f"]:
                frame[2] = bytes.fromhex(frame[2])
    return record


def stable_bytes(record, wire):
    # The typed fixture supplies pair boundaries. Check them against the
    # publication before copying the original slices under a new map head.
    if cbor(record) != wire:
        raise ValueError("publication mismatch")
    offset = len(head(5, len(record)))
    kept = []
    for key in sorted(record, key=cbor):
        end = offset + len(cbor(key)) + len(cbor(record[key]))
        if key not in ("h", "tp"):
            kept.append(wire[offset:end])
        offset = end
    return head(5, len(kept)) + b"".join(kept)


def publication(display, wire):
    record = typed_record(display)
    ring = {"tlm": "t", "diag": "t", "evt": "e", "alm": "e"}[record["mt"]]
    return [ring, record["b"], record["sq"]], stable_bytes(record, wire)


def _receipt_digest(raw: bytes) -> bytes:
    return sha256(raw).digest()[:16]


def entry(vector, outcome):
    raw = bytes.fromhex(vector["digest_input_hex"])
    return [*vector["identity"], outcome, _receipt_digest(raw)]


def receipt(entries):
    return cbor({"pv": [1, 0], "mt": "ack", "acks": entries})


def recovery(identity, raw, *, stored=False):
    ring, boot, sequence = identity
    wrapper = {"pv": [1, 0], "mt": "recover", "ring": ring, "b": boot,
               "sq": sequence, "raw": raw, "digest": _receipt_digest(raw)}
    if stored:
        if raw[0] == 1:
            _, kind, _, _, b, sq, _, _ = struct.unpack("<BBBBIIQI", raw[:24])
            header_ring = {1: "e", 2: "e", 3: "t", 4: "t"}[kind]
            if [header_ring, b, sq] != identity:
                raise ValueError("stored header identity mismatch")
        wrapper["stored"] = True
    return cbor(wrapper)


class Conformance(unittest.TestCase):
    def test_eight_typed_records_match_pinned_publication_bytes(self):
        self.assertEqual(len(RECORDS), 8)
        for vector in RECORDS:
            with self.subTest(name=vector["name"]):
                record = typed_record(vector["record"])
                self.assertEqual(cbor(record).hex(), vector["publish_cbor_hex"])

    def test_published_records_match_pinned_identities_stable_bytes_and_digests(self):
        for vector in RECORDS:
            with self.subTest(name=vector["name"]):
                identity, stable = publication(vector["record"], bytes.fromhex(vector["publish_cbor_hex"]))
                self.assertEqual(identity, vector["identity"])
                self.check_digest(stable, vector)

    def check_digest(self, stable, vector):
        self.assertEqual(stable.hex(), vector["digest_input_hex"])
        self.assertEqual(sha256(stable).hexdigest(), vector["sha256"])
        self.assertEqual(sha256(stable).digest()[:16].hex(), vector["receipt_digest_hex"])

    def test_removing_delivery_fields_preserves_nested_tp_and_h(self):
        record = {"h": True, "tp": 8, "x": {"h": False, "tp": 3}}
        wire = bytes.fromhex("a36168f56178a26168f46274700362747008")
        self.assertEqual(stable_bytes(record, wire).hex(), "a16178a26168f462747003")

    def test_changing_one_can_byte_preserves_identity_but_changes_digest(self):
        history, live, no_clock, conflict = RECORDS[:4]
        for retry in (live, no_clock):
            self.assertEqual(retry["identity"], history["identity"])
            self.assertEqual(retry["digest_input_hex"], history["digest_input_hex"])
        self.assertEqual(conflict["identity"], history["identity"])
        changed = deepcopy(no_clock["record"])
        changed["p"][0]["f"][0][2] = "13E000789E4200FE"
        self.assertEqual(changed, conflict["record"])
        self.assertNotEqual(conflict["receipt_digest_hex"], history["receipt_digest_hex"])
        with self.assertRaisesRegex(ValueError, "publication mismatch"):
            publication(changed, bytes.fromhex(no_clock["publish_cbor_hex"]))

    def test_receipt_entries_match_pinned_bytes_sizes_and_displays(self):
        first, mixed = VECTORS["receipts"]
        self.check_receipt(first, 55, [entry(RECORDS[0], "accepted")])
        self.check_receipt(mixed, 93, [entry(RECORDS[4], "accepted"),
                                       entry(RECORDS[6], "quarantined")])
        self.check_receipt(STORED["receipt"], 58, [entry(STORED, "quarantined")])

    def check_receipt(self, vector, size, entries):
        wire = receipt(entries)
        self.assertEqual(len(wire), size)
        self.assertEqual(vector["payload_bytes"], size)
        self.assertEqual(wire.hex(), vector["receipt_cbor_hex"], "receipt mismatch")
        self.assertEqual(vector["receipt_display"], {
            "pv": [1, 0], "mt": "ack",
            "acks": [[*ack[:-1], ack[-1].hex()] for ack in entries],
        })
        if "payload_sha256" in vector:
            self.assertEqual(sha256(wire).hexdigest(), vector["payload_sha256"])

    def test_conflicting_digest_fails_receipt_comparison(self):
        with self.assertRaisesRegex(AssertionError, "receipt mismatch"):
            self.check_receipt(VECTORS["receipts"][0], 55, [entry(RECORDS[3], "accepted")])

    def test_eight_maximum_width_entries_produce_a_356_byte_receipt(self):
        entries = [["t", 0xffffffff, 0xffffffff - i, "quarantined", bytes(16)]
                   for i in range(8)]
        self.assertEqual(len(receipt(entries)), 356)

    def test_t1_stable_bytes_produce_the_pinned_182_byte_recovery(self):
        t1 = RECORDS[0]
        raw = bytes.fromhex(t1["digest_input_hex"])
        self.assertEqual(len(raw), 116)
        wire = recovery(t1["identity"], raw)
        self.assertEqual(len(wire), 182)
        self.assertEqual(sha256(wire).hexdigest(),
                         "03788d4c1719f777011b3ce5ca961f591b82eb3a4aedf85421d5d685721ff122")

    def test_stored_header_and_body_match_pinned_digest_and_recovery_bytes(self):
        header = bytes.fromhex(STORED["header_hex"])
        self.assertEqual(len(header), 24)
        raw = header + bytes.fromhex(STORED["body_hex"])
        self.check_digest(raw, STORED)
        vector = STORED["recovery"]
        wire = recovery(STORED["identity"], raw, stored=True)
        self.assertEqual(len(wire), 99)
        self.assertEqual(vector["payload_bytes"], 99)
        self.assertEqual(wire.hex(), vector["recovery_cbor_hex"])
        self.assertEqual(sha256(wire).hexdigest(), vector["payload_sha256"])
        display = vector["recovery_display"]
        self.assertEqual(display["raw"], raw.hex())
        self.assertEqual(display["digest"], STORED["receipt_digest_hex"])
        self.assertEqual(cbor(dict(display, raw=raw, digest=bytes.fromhex(display["digest"]))), wire)

    def test_stored_recovery_rejects_sequence_mismatching_header(self):
        raw = bytes.fromhex(STORED["digest_input_hex"])
        ring, boot, sequence = STORED["identity"]
        with self.assertRaisesRegex(ValueError, "header identity"):
            recovery([ring, boot, sequence + 1], raw, stored=True)

    def test_fixtures_share_device_scope_and_stored_topics_use_nonretained_qos1(self):
        for fixture_data in (VECTORS, STORED):
            self.assertEqual((fixture_data["org"], fixture_data["did"]), ("demo", "CR1-000017"))
        for vector, channel in ((STORED["recovery"], "recover"), (STORED["receipt"], "ack")):
            self.assertEqual(vector["topic"], f"fms/v1/demo/dev/CR1-000017/{channel}")
            self.assertEqual(vector["qos"], 1)
            self.assertIs(vector["retain"], False)


if __name__ == "__main__":
    unittest.main(verbosity=2)
