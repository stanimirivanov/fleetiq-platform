"""Only the explicit bench command can opt in to an unauthenticated run."""
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bench
import joint

PROFILE = dict(host="192.0.2.1", port=1883, transport="plaintext", org="demo",
               did="CR1-000017", catalogue="es3000-enersys-v1", max_payload=1400)


class Bench(unittest.TestCase):
    def test_refuse_oversized_private_profile_before_start(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "bench.json"
            path.write_text(json.dumps(PROFILE) + " " * 4096)
            path.chmod(0o600)
            with self.assertRaises(SystemExit):
                bench.main(["standby", str(path)])

    def test_only_a_deliberate_start_can_open_mqtt(self):
        with tempfile.TemporaryDirectory() as root, patch("os.execve") as execute, \
                patch("subprocess.run") as run:
            path = Path(root) / "bench.json"
            path.write_text(json.dumps(PROFILE))
            path.chmod(0o600)
            bench.main([])
            bench.main(["standby", str(path)])
            for flags in ([], ["--sole-writer"], ["--start"], ["--restricted", "--disposable"]):
                with self.assertRaises(SystemExit):
                    bench.main(["serve", str(path), *flags])
            with self.assertRaises(SystemExit):
                joint.main(["serve", str(path)])
            execute.assert_not_called()
            run.assert_not_called()

    def test_one_fixed_profile_only(self):
        bench.validate(PROFILE)
        for override in (dict(host="example.org"), dict(host="0.0.0.0"), dict(host="224.0.1.1"),
                         dict(port=8883), dict(transport="mtls"), dict(catalogue="battery-a1-bus0"),
                         dict(org="other/+"), dict(did="DEV\n"), dict(max_payload=16384),
                         dict(allow=True), dict(confirmed=True)):
            with self.subTest(field=next(iter(override))), self.assertRaises((SystemExit, ValueError)):
                bench.validate(dict(PROFILE, **override))
