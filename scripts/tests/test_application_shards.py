"""Exercise the hosted pilot's public CLI with a real, dependency-free archive."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "application-shards.py"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def fixture_environment(parent):
    # A Git hook can export the caller's repository, index and configuration.
    env = {k: v for k, v in parent.items() if not k.upper().startswith("GIT_")}
    env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
    return env


class Shards(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.env = {k: v for k, v in fixture_environment(os.environ).items()
                    if not k.startswith(("GITHUB_", "CARGO_TARGET_", "RUSTUP_TOOLCHAIN"))}
        self.env.update(GITHUB_SHA="a" * 40, CARGO_PROFILE_TEST_DEBUG="line-tables-only")
        shutil.copy(SCRIPT.parents[1] / "rust-toolchain.toml", self.root)
        (self.root / ".config").mkdir()
        policy = tomllib.loads((SCRIPT.parents[1] / ".config/nextest.toml").read_text())
        self.config = self.root / ".config/nextest.toml"
        self.config.write_text(
            f'nextest-version = "{policy["nextest-version"]}"\n[profile.ci]\nretries = 0\n')
        (self.root / "Cargo.toml").write_text(
            '[workspace]\nmembers = ["postgres"]\n'
            '[package]\nname = "fleetiq-server"\nversion = "1.0.0"\nedition = "2024"\n')
        (self.root / "postgres/tests").mkdir(parents=True)
        (self.root / "postgres/Cargo.toml").write_text(
            '[package]\nname = "fleetiq-postgres"\nversion = "1.0.0"\nedition = "2024"\n')
        (self.root / "src").mkdir()
        (self.root / "tests").mkdir()
        self.server = self.root / "src/lib.rs"
        self.postgres = self.root / "postgres/tests/alert_lifecycle.rs"
        self.server.write_text("""
            #[test] fn a() {}
            #[test] #[ignore] fn c() { panic!() }
            mod tcp_ingestion { mod tests { mod measured {
                #[test] fn measured_bounded_tcp_envelope() {
                    std::fs::create_dir_all("target/ingestion-measurements").unwrap();
                    std::fs::write("target/ingestion-measurements/sample.json",
                        r#"{"schema":"fleetiq.ingestion-measurement.v1"}"#).unwrap();
                }
            } } }
        """)
        self.postgres.write_text("""
            mod measured {
                #[test] fn measured_retained_history_selection() {
                    std::fs::create_dir_all("../target/alert-selection-measurements").unwrap();
                    std::fs::write("../target/alert-selection-measurements/sample.json",
                        r#"{"schema":"fleetiq.alert-selection-measurement.v1"}"#).unwrap();
                }
            }
            #[test] fn z() {}
        """)
        (self.root / "tests/other.rs").write_text(
            "#[test] fn a() {}\n#[test] fn b() {}\n#[test] #[ignore] fn c() { panic!() }\n")
        (self.root / "tests/empty.rs").write_text("")
        subprocess.run(["cargo", "generate-lockfile"], cwd=self.root, env=self.env, check=True)

    def cli(self, *args, error=None):
        self.check_command([sys.executable, SCRIPT, *args], error)

    def isolated(self, *args, error=None):
        self.check_command([self.xtask, "app-isolation", "shards", *args], error)

    def check_command(self, command, error):
        proc = subprocess.run(command, cwd=self.root, env=self.env, capture_output=True, text=True)
        if error:
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn(error, proc.stderr)
        else:
            self.assertEqual(proc.returncode, 0, proc.stderr)

    def test_fixture_git_init_ignores_caller_checkout_and_index(self):
        with tempfile.TemporaryDirectory() as caller:
            git_dir = Path(caller) / ".git"
            env = fixture_environment(dict(self.env, GIT_DIR=str(git_dir), GIT_WORK_TREE=caller,
                                           GIT_INDEX_FILE=str(git_dir / "index")))
            subprocess.run(["git", "init", "--quiet"], cwd=self.root, env=env, check=True)
            self.assertTrue((self.root / ".git").is_dir())
            self.assertFalse(git_dir.exists())
            subprocess.run(["git", "add", "Cargo.toml"], cwd=self.root, env=env, check=True)
            self.assertTrue((self.root / ".git/index").is_file())
            self.assertFalse(git_dir.exists())

    def test_isolated_shards_require_committed_sources_and_complete_evidence(self):
        """Share one archive across the workers and verifier, then break the source commits."""
        messages = subprocess.check_output(
            ["cargo", "build", "--manifest-path", "harness/Cargo.toml", "--locked", "--message-format=json"],
            cwd=SCRIPT.parents[1], env=fixture_environment(os.environ), text=True)
        self.xtask, = (m["executable"] for m in map(json.loads, messages.splitlines())
                       if m.get("executable") and m["target"]["name"] == "fleetiq-xtask")
        self.env.pop("GITHUB_SHA")
        self.env.update(CARGO_PROFILE_DEV_DEBUG="line-tables-only", TMPDIR=str(self.root))
        shutil.copy(SCRIPT.parents[1] / ".config/nextest.toml", self.config)
        for name in ("fleetiq-archive", "fleetiq-protocol-wasm"):
            (self.root / name / "src").mkdir(parents=True)
            (self.root / name / "src/lib.rs").touch()
            (self.root / name / "Cargo.toml").write_text(
                f'[package]\nname = "{name}"\nversion = "1.0.0"\nedition = "2024"\n')
        cargo = self.root / "Cargo.toml"
        cargo.write_text(cargo.read_text().replace('["postgres"]', '["postgres", "fleetiq-*"]'))
        subprocess.run(["cargo", "generate-lockfile"], cwd=self.root, env=self.env, check=True)
        (self.root / "scripts").mkdir()
        shutil.copy(SCRIPT, self.root / "scripts")
        (self.root / "harness").mkdir()
        (self.root / "harness/marker").touch()
        with self.server.open("a") as server:
            server.write("""
                #[test] fn committed_fixture() {
                    assert!(!std::path::Path::new("harness").exists());
                    assert!(!std::path::Path::new("untracked").exists());
                    assert!(std::path::Path::new("fixture").exists());
                }
            """)
        (self.root / "fixture").touch()

        def git(*args):
            subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=test@example.invalid",
                            "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", *args],
                           cwd=self.root, env=self.env, check=True)

        git("init", "--quiet")
        git("add", ".")
        git("commit", "-qm", "fixture")
        (self.root / "untracked").touch()
        scratch = self.root / "fleetiq-isolation-shards"
        with self.subTest("existing scratch symlink is preserved"):
            scratch.symlink_to(self.root, target_is_directory=True)
            self.isolated("build", "pilot", error="fresh isolation directory")
            self.assertTrue(scratch.is_symlink())
            scratch.unlink()

        with self.subTest("ordinary archives cannot produce isolated receipts"):
            self.cli("build", "ordinary")
            self.env["MANIFEST_SHA256"] = digest(self.root / "ordinary/manifest.json")
            self.isolated("run", "ordinary", "1", "discard", error="wrong producer")
            self.assertFalse((self.root / "discard/result.json").exists())

        with self.subTest("both shards and baseline run from the committed archive"):
            self.isolated("build", "pilot")
            self.env["MANIFEST_SHA256"] = digest(self.root / "pilot/manifest.json")
            for part in ["1", "2", "baseline"]:
                self.isolated("run", "pilot", part, part)
                self.env[f"RESULT_{part.upper()}_SHA256"] = digest(self.root / part / "result.json")
                self.assertFalse(scratch.exists())
        with self.subTest("verification needs receipts but no test archive"):
            (self.root / "pilot/tests.tar.zst").unlink()
            verify = ("verify", "pilot", "1", "2", "baseline")
            jobs = {job: {"result": "success"} for job in
                    ["rust-isolation", "isolation-shard-build", "isolation-shard-1",
                     "isolation-shard-2", "isolation-shard-baseline"]}
            self.env["NEEDS_JSON"] = json.dumps(jobs)
            self.isolated(*verify)
        with self.subTest("a missing control or worker prevents qualification"):
            for job in ["rust-isolation", "isolation-shard-2"]:
                self.env["NEEDS_JSON"] = json.dumps({k: v for k, v in jobs.items() if k != job})
                self.isolated(*verify, error=f"unsuccessful job: {job}")
            self.env["NEEDS_JSON"] = json.dumps(jobs)
        with self.subTest("missing receipts and incomplete coverage fail verification"):
            path = self.root / "1/result.json"
            receipt = json.loads(path.read_text())
            path.unlink()
            self.isolated(*verify, error="missing or tampered")
            receipt["passed"] = [case for case in receipt["passed"] if case[1] != "a"]
            path.write_text(json.dumps(receipt))
            self.env["RESULT_1_SHA256"] = digest(path)
            self.isolated(*verify, error="coverage")

        with self.subTest("an untracked fixture cannot rescue the committed suite"):
            git("rm", "-q", "fixture")
            git("commit", "-qm", "missing runtime fixture")
            (self.root / "fixture").touch()  # An untracked local copy cannot rescue the test.
            self.isolated("build", "broken")
            self.env["MANIFEST_SHA256"] = digest(self.root / "broken/manifest.json")
            self.isolated("run", "broken", "baseline", "failed", error="committed_fixture")
            self.assertFalse((self.root / "failed/result.json").exists())

        with self.subTest("dirty sources and failing committed doctests prevent publication"):
            self.server.write_text('//! ```\n//! panic!("broken doctest");\n//! ```\n' + self.server.read_text())
            self.isolated("build", "dirty", error="commit tracked changes")
            git("commit", "-qam", "broken doctest")
            self.isolated("build", "docs", error="run application doctests")
            self.assertFalse((self.root / "docs/manifest.json").exists())

    def test_failed_process_retains_diagnostic_and_emits_no_receipt(self):
        self.server.write_text(self.server.read_text() + '#[test] fn fail() { panic!("fixture failure") }')
        self.cli("build", "archive")
        self.env["MANIFEST_SHA256"] = digest(self.root / "archive/manifest.json")
        shutil.rmtree(self.root / "target")
        self.cli("run", "archive", "baseline", "failed", error="fixture failure")
        self.assertFalse((self.root / "failed/result.json").exists())

    def test_ignored_measured_fixture_rejected(self):
        self.postgres.write_text(self.postgres.read_text().replace("#[test] fn measured", "#[test] #[ignore] fn measured"))
        self.cli("build", "archive", error="missing or ignored measured fixture")

    def test_missing_measured_fixture_rejected(self):
        self.server.write_text(self.server.read_text().replace("measured_bounded_tcp_envelope", "renamed"))
        self.cli("build", "archive", error="missing or ignored measured fixture")
        self.assertFalse((self.root / "archive/manifest.json").exists())

    def test_version_must_match_policy(self):
        self.config.write_text('nextest-version = "0.9.1"\n[profile.ci]\nretries = 0\n')
        self.cli("build", "archive", error="wrong Nextest version")

    def test_baseline_requires_both_measurements(self):
        with self.config.open("a") as policy:
            policy.write('default-filter = "not test(measured_retained_history_selection)"\n')
        self.cli("build", "archive")
        self.env["MANIFEST_SHA256"] = digest(self.root / "archive/manifest.json")
        shutil.rmtree(self.root / "target")
        self.cli("run", "archive", "baseline", "failed", error="missing baseline measurement")
        self.assertFalse((self.root / "failed/result.json").exists())

    def test_inventory(self):
        self.cli("build", "archive")
        manifest = json.loads((self.root / "archive/manifest.json").read_text())
        self.assertEqual(manifest["inventory"], {
            "fleetiq-server": {"a": False, "c": True,
                               "tcp_ingestion::tests::measured::measured_bounded_tcp_envelope": False},
            "fleetiq-postgres::alert_lifecycle": {"measured::measured_retained_history_selection": False,
                                                  "z": False},
            "fleetiq-server::other": {"a": False, "b": False, "c": True},
            "fleetiq-server::empty": {},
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
            receipt = json.loads(result.read_text())
            self.assertEqual(len(receipt["measurements"]), 2 if part == "baseline" else 1)
            passed = receipt["passed"]
            self.assertEqual(len(passed), 6 if part == "baseline" else 3)
            self.assertTrue(all(name != "c" for _, name in passed))

        (self.root / "archive/tests.tar.zst").unlink()
        verify = ("verify", "archive", "1", "2", "baseline")
        self.cli(*verify)
        evidence = self.root / "baseline/ingestion-measurements/sample.json"
        sample = evidence.read_text()
        evidence.unlink()
        self.cli(*verify, error="expected one ingestion measurement")
        evidence.write_text(sample + " ")
        self.cli(*verify, error="tampered evidence")
        evidence.write_text(sample)
        path = self.root / "1/result.json"
        original = json.loads(path.read_text())
        path.write_text("{}")
        self.cli(*verify, error="tampered")
        second = json.loads((self.root / "2/result.json").read_text())
        passed = original["passed"]
        for edits, error in [
            ({"passed": [case for case in passed if case[1] != "a"]}, "coverage"),
            ({"passed": passed + passed}, "duplicate"),
            ({"passed": passed + [next(case for case in second["passed"] if "::" not in case[1])]}, "overlap"),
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
        metadata = self.root / "archive/manifest.json"
        manifest["inventory"]["fleetiq-postgres::alert_lifecycle"].pop("measured::measured_retained_history_selection")
        metadata.write_text(json.dumps(manifest))
        self.env["MANIFEST_SHA256"] = digest(metadata)
        self.cli(*verify, error="missing or ignored measured fixture")
        manifest["context"]["attempt"] = "previous"
        metadata.write_text(json.dumps(manifest))
        self.env["MANIFEST_SHA256"] = digest(metadata)
        self.cli(*verify, error="wrong producer")


if __name__ == "__main__":
    unittest.main()
