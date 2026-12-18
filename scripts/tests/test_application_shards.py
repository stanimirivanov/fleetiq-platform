"""Exercise the hosted pilot's public CLI with a real, dependency-free archive."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "application-shards.py"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


class Shards(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.env = {k: v for k, v in os.environ.items()
                    if not k.startswith(("GITHUB_", "CARGO_TARGET_", "RUSTUP_TOOLCHAIN"))}
        self.env.update(GITHUB_SHA="a" * 40, CARGO_PROFILE_TEST_DEBUG="line-tables-only")
        shutil.copy(SCRIPT.parents[1] / "rust-toolchain.toml", self.root)
        (self.root / ".config").mkdir()
        (self.root / ".config/nextest.toml").write_text(
            'nextest-version = "0.9.145"\n[profile.ci]\nretries = 0\n')
        (self.root / "Cargo.toml").write_text(
            '[package]\nname = "fixture"\nversion = "1.0.0"\nedition = "2024"\n')
        for path in ["src/lib.rs", "tests/other.rs"]:
            (self.root / path).parent.mkdir()
            (self.root / path).write_text(
                "#[test] fn a() {}\n#[test] fn b() {}\n#[test] #[ignore] fn c() { panic!() }\n")
        (self.root / "tests/empty.rs").write_text("")
        subprocess.run(["cargo", "generate-lockfile"], cwd=self.root, env=self.env, check=True)

    def cli(self, *args, error=None):
        proc = subprocess.run([sys.executable, SCRIPT, *args], cwd=self.root,
                              env=self.env, capture_output=True, text=True)
        if error:
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn(error, proc.stderr)
        else:
            self.assertEqual(proc.returncode, 0, proc.stderr)

    def test_failed_process_retains_diagnostic_and_emits_no_receipt(self):
        (self.root / "src/lib.rs").write_text('#[test] fn fail() { panic!("fixture failure") }')
        self.cli("build", "archive")
        self.env["MANIFEST_SHA256"] = digest(self.root / "archive/manifest.json")
        shutil.rmtree(self.root / "target")
        self.cli("run", "archive", "baseline", "failed", error="fixture failure")
        self.assertFalse((self.root / "failed/result.json").exists())

    def test_inventory(self):
        self.cli("build", "archive")
        manifest = json.loads((self.root / "archive/manifest.json").read_text())
        self.assertEqual(manifest["inventory"], {
            "fixture": {"a": False, "b": False, "c": True},
            "fixture::other": {"a": False, "b": False, "c": True},
            "fixture::empty": {},
        })

        self.env["MANIFEST_SHA256"] = digest(self.root / "archive/manifest.json")
        self.cli("run", "archive", "1", "1", error="fresh target")
        archive = self.root / "archive/tests.tar.zst"
        original_archive = archive.read_bytes()
        archive.write_bytes(b"tampered")
        self.cli("run", "archive", "1", "1", error="tampered archive")
        archive.write_bytes(original_archive)
        for part in ["1", "2", "baseline"]:
            shutil.rmtree(self.root / "target")
            self.cli("run", "archive", part, part)
            result = self.root / part / "result.json"
            self.env[f"RESULT_{part.upper()}_SHA256"] = digest(result)
            passed = json.loads(result.read_text())["passed"]
            self.assertEqual(len(passed), 4 if part == "baseline" else 2)
            self.assertTrue(all(name != "c" for _, name in passed))

        (self.root / "archive/tests.tar.zst").unlink()
        verify = ("verify", "archive", "1", "2", "baseline")
        self.cli(*verify)
        path = self.root / "1/result.json"
        original = json.loads(path.read_text())
        path.write_text("{}")
        self.cli(*verify, error="tampered")
        second = json.loads((self.root / "2/result.json").read_text())
        passed = original["passed"]
        for edits, error in [
            ({"passed": passed[:-1]}, "coverage"),
            ({"passed": passed + passed}, "duplicate"),
            ({"passed": second["passed"]}, "overlap"),
            ({"job": "shard-2"}, "wrong receipt"),
            ({"manifest_sha256": "0" * 64}, "wrong receipt"),
            ({}, None),
        ]:
            path.write_text(json.dumps(original | edits))
            self.env["RESULT_1_SHA256"] = digest(path)
            self.cli(*verify, error=error)
        self.env["GITHUB_SHA"] = "b" * 40
        self.cli(*verify, error="revision")
        self.env["GITHUB_SHA"] = "a" * 40
        jobs = {job: {"result": "success"} for job in
                ["rust-tests", "shard-build", "shard-1", "shard-2", "shard-baseline"]}
        self.env["NEEDS_JSON"] = json.dumps(jobs)
        self.cli(*verify)
        for outcome in ["failure", "cancelled", "skipped"]:
            jobs["shard-2"]["result"] = outcome
            self.env["NEEDS_JSON"] = json.dumps(jobs)
            self.cli(*verify, error="unsuccessful job: shard-2")
        del self.env["NEEDS_JSON"]
        path.unlink()
        self.cli(*verify, error="missing")
        manifest["context"]["attempt"] = "previous"
        metadata = self.root / "archive/manifest.json"
        metadata.write_text(json.dumps(manifest))
        self.env["MANIFEST_SHA256"] = digest(metadata)
        self.cli(*verify, error="wrong producer")


if __name__ == "__main__":
    unittest.main()
