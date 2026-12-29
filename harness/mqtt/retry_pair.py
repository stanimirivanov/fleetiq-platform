"""Black-box checks of the offline retry comparator, with no lab or broker."""
import os
from pathlib import Path
import subprocess
import unittest
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from canrover import RECORDS, STORED, recovery

ROOT = Path(__file__).resolve().parents[2]
BINARY = ROOT / os.environ.get("CARGO_TARGET_DIR", "target") / "debug/examples/retry_pair"
PREFIX = "fms/v1/demo/dev/CR1-000017/"


def observation(channel, index):
    return f"1 0 {PREFIX}{channel} {RECORDS[index]['publish_cbor_hex']}"


LIVE = observation("tlm/live", 1)
HISTORY = observation("tlm/hist", 0)


class RetryPair(unittest.TestCase):
    def check_pair(self, first, second, result, code=0):
        inputs = f"demo CR1-000017 1400\n{first}\n{second}\n".encode()
        run = subprocess.run([BINARY], input=inputs, capture_output=True, timeout=5)
        self.assertEqual((run.returncode, run.stdout, run.stderr),
                         (code, (result + "\n").encode(), b""))

    def test_delivery_fields_do_not_change_the_record(self):
        self.check_pair(LIVE, HISTORY, "same-record")

    def test_stored_bytes_are_not_ordinary_publications(self):
        sample = f"1 0 {PREFIX}recover {STORED['recovery']['recovery_cbor_hex']}"
        self.check_pair(sample, sample, "incomplete", 2)

    def test_normal_recovery_preserves_original_content(self):
        record = RECORDS[0]
        wire = recovery(record["identity"], bytes.fromhex(record["digest_input_hex"]))
        self.check_pair(HISTORY, f"1 0 {PREFIX}recover {wire.hex()}", "same-record")
        self.check_pair(HISTORY, f"1 0 {PREFIX}recover {wire.hex()}00", "incomplete", 2)

    def test_separates_identity_change_from_content_change(self):
        self.check_pair(LIVE, observation("tlm/live", 3), "changed-content", 1)
        self.check_pair(LIVE, observation("evt", 4), "different-key", 1)
        for channel, index in (("evt", 4), ("alm", 5), ("diag", 6)):
            sample = observation(channel, index)
            self.check_pair(sample, sample, "same-record")

    def test_rejects_ambiguous_or_unscoped_observations(self):
        for invalid in (
            LIVE.replace("1 0 ", "0 0 "), LIVE.replace("1 0 ", "1 1 "),
            LIVE.replace("demo", "other"), LIVE.replace("CR1-000017", "OTHER"),
            LIVE.replace("live", "hist"), LIVE + "00", LIVE[:-1], LIVE + "\n" + LIVE,
            LIVE.replace("0100", "01+0", 1), LIVE + "ff" * 32768, "",
        ):
            self.check_pair(invalid, HISTORY, "incomplete", 2)
            self.check_pair(HISTORY, invalid, "incomplete", 2)


if __name__ == "__main__":
    unittest.main()
