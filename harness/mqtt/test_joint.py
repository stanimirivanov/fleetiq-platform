"""Offline interlocks for the standalone CANRover qualification server."""
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import joint

PROFILE = dict(host="192.168.3.1", port=8883, transport="mtls", org="demo",
               did="CR1-000017", catalogue="battery-a1-bus0", max_payload=1400,
               provisioned_ms=1798100000000)


class Standby(unittest.TestCase):
    def test_no_arguments_or_standby_never_start_subscriber(self):
        with patch("os.execve") as execute, patch("subprocess.run") as run:
            joint.main([])
            with tempfile.TemporaryDirectory() as root:
                path = Path(root) / "bench.json"
                path.write_text(json.dumps(dict(PROFILE, host="192.0.2.1", port=1883,
                                                transport="plaintext", catalogue="unverified")))
                path.chmod(0o600)
                joint.main(["standby", str(path)])
                for action in ("prepare", "serve"):
                    with self.assertRaises(SystemExit):
                        joint.main([action, str(path)])
            execute.assert_not_called()
            run.assert_not_called()

    def test_receipt_authority_needs_private_mtls_and_supported_catalogue(self):
        joint.validate(PROFILE, active=True)
        for override in (dict(host="192.0.2.1"), dict(host="127.0.0.1"), dict(port=1883),
                         dict(transport="plaintext"), dict(catalogue="unknown"), dict(org="#"),
                         dict(did="DEV\n\\q"), dict(max_payload=16385), dict(provisioned_ms=True),
                         dict(extra=True)):
            with self.subTest(field=next(iter(override))), self.assertRaises(SystemExit):
                joint.validate(dict(PROFILE, **override), active=True)

    def test_database_must_be_disposable_and_local(self):
        valid = "postgres://a@127.0.0.1:5432/mqtt_joint_" + "a" * 32
        self.assertEqual(joint.database(valid)["PGHOST"], "127.0.0.1")
        for url in (valid.replace("127.0.0.1", "localhost"), valid.replace("127.0.0.1", "192.0.2.1"),
                    valid.replace(":5432", ""), valid + "?host=remote", valid + "#other",
                    valid.replace("mqtt_joint_", "app_"), valid[:-1]):
            with self.subTest(url=url), self.assertRaises(SystemExit):
                joint.database(url)
