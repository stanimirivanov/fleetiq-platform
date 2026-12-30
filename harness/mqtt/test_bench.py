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
    def test_adapted_j3_standby_requires_private_login_and_separate_authorization(self):
        with tempfile.TemporaryDirectory() as root, patch("os.execve") as execute, \
                patch("subprocess.run") as run:
            path = Path(root) / "bench.json"
            login = Path(root) / "mqtt-login.json"
            plan = dict(PROFILE, mode="adapted-j3", port=21883)
            path.write_text(json.dumps(plan))
            path.chmod(0o600)
            login.write_text(json.dumps(dict(username="reader", password="temporary")))
            login.chmod(0o600)
            bench.main(["standby", str(path)])
            for port in (0, 65536, True, "21883"):
                with self.subTest(port=port), self.assertRaises(SystemExit):
                    bench.validate(dict(plan, port=port))
            for flags in ([], bench.START, ["--start", "--adapted-j3"]):
                with self.assertRaises(SystemExit):
                    bench.main(["serve", str(path), *flags])
            path.write_text(json.dumps(PROFILE))
            with self.assertRaises(SystemExit):
                bench.main(["serve", str(path), *bench.J3_START])
            path.write_text(json.dumps(plan))
            login.chmod(0o644)
            with self.assertRaises(SystemExit):
                bench.main(["standby", str(path)])
            login.chmod(0o600)
            for raw in ('{}', '{"username":"a"}', '{"username":"","password":"a"}',
                        '{"username":"a","password":" "}', '{"username":"a","password":"b","x":1}',
                        '{"username":"a","password":1}', '{"username":"a","password":"a\\u0000"}',
                        '{"username":"a","username":"b","password":"c"}', " " * 4097):
                login.write_text(raw)
                with self.assertRaises((ValueError, SystemExit)):
                    bench.main(["standby", str(path)])
            login.unlink()
            with self.assertRaises(FileNotFoundError):
                bench.main(["standby", str(path)])
            login.symlink_to(path)
            with self.assertRaises(SystemExit):
                bench.main(["standby", str(path)])
            execute.assert_not_called()
            run.assert_not_called()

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
