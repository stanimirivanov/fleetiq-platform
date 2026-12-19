"""Build, execute and reconcile the opt-in application Nextest archive."""

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
import tomllib

ROOT = Path.cwd()
TARGET = ROOT / "target"
POLICY = (ROOT / ".config/nextest.toml").read_bytes()
NEXTEST_VERSION = tomllib.loads(POLICY.decode())["nextest-version"]
FLAGS = ["--workspace", "--all-features", "--locked", "--profile", "ci"]
ENV = os.environ
NEXT = ["cargo", "nextest"]
ISOLATED = sys.argv[1:2] == ["--isolation"]
JOB = "isolation-shard" if ISOLATED else "shard"


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def output(*args):
    return subprocess.check_output(args, text=True)


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def publish(directory, key, data):
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / f"{key}.json"
    path.write_text(json.dumps(data, sort_keys=True) + "\n")
    with open(ENV.get("GITHUB_OUTPUT", "/dev/stdout"), "a") as out:
        print(f"{key}_sha256={sha(path)}", file=out)


def context(job):
    hosted = ENV.get("GITHUB_ACTIONS") == "true"
    if ISOLATED:
        revision = sys.argv[2]
        require(not (ROOT / "harness").exists() and not (ROOT / "harness").is_symlink(), "unexpected harness")
        require(ENV.get("CARGO_PROFILE_DEV_DEBUG") == "line-tables-only", "wrong dev debug profile")
    else:
        revision = output("git", "rev-parse", "HEAD").strip() if hosted or Path(".git").exists() else ENV["GITHUB_SHA"]
    require(re.fullmatch("[a-f0-9]{40}", revision) and ENV.get("GITHUB_SHA", revision) == revision,
            "wrong checkout revision")
    if hosted:
        require(ENV["GITHUB_JOB"] == job, "wrong job")
    require(ENV.get("CARGO_PROFILE_TEST_DEBUG") == "line-tables-only", "wrong test debug profile")
    return {
        "producer": f"{JOB}-build", "revision": revision, "workspace": str(ROOT),
        "run": ENV["GITHUB_RUN_ID"] if hosted else "local",
        "attempt": ENV["GITHUB_RUN_ATTEMPT"] if hosted else "local",
        "repository": ENV["GITHUB_REPOSITORY"] if hosted else "local",
        "rustc": output("rustc", "-vV"), "flags": FLAGS,
        "debug": ENV["CARGO_PROFILE_TEST_DEBUG"], "policy": hashlib.sha256(POLICY).hexdigest(),
        "nextest": NEXTEST_VERSION,
        "runner": [ENV.get(k) for k in ("RUNNER_OS", "RUNNER_ARCH", "ImageOS")],
        "flags_sha256": hashlib.sha256(json.dumps({
            k: ENV.get(k) for k in ("RUSTFLAGS", "RUSTDOCFLAGS", "CARGO_ENCODED_RUSTFLAGS",
                                    "CARGO_BUILD_TARGET", "CARGO_BUILD_RUSTFLAGS")
        }).encode()).hexdigest(),
    }


def libtest(binary, *flags):
    names = set()
    for line in output(binary, "--list", "--format", "terse", *flags).splitlines():
        name, _, kind = line.rpartition(": ")
        require(name and kind == "test" and name not in names, f"invalid Cargo test: {line}")
        names.add(name)
    return names


def metadata(root):
    return ["--binaries-metadata", root / "target/nextest/binaries-metadata.json",
            "--cargo-metadata", root / "target/nextest/cargo-metadata.json"]


def suites(*options):
    listing = json.loads(output(*NEXT, "list", "--profile", "ci", "--message-format", "json", *options))
    require(listing["rust-build-meta"]["target-directory"] == str(TARGET), "wrong target directory")
    result = listing["rust-suites"]
    require(result and all(s["status"] == "listed" for s in result.values()), "unlisted binaries")
    return result


def inventory(listing):
    return {key: {name: case["ignored"] for name, case in suite["testcases"].items()}
            for key, suite in listing.items()}


def build(directory):
    binding = context(f"{JOB}-build")
    directory.mkdir(parents=True, exist_ok=True)
    archive = directory / "tests.tar.zst"
    start = time.monotonic()
    messages = output(*NEXT, "archive", *FLAGS, "--archive-file", archive, "--cargo-message-format", "json")
    elapsed = time.monotonic() - start
    # Cargo's own artifacts define the binary universe, including empty suites.
    binaries = set()
    for message in map(json.loads, messages.splitlines()):
        if message["reason"] == "compiler-artifact" and message["profile"]["test"] and message["executable"]:
            binaries.add(message["executable"])
    with tempfile.TemporaryDirectory() as temp:
        options = metadata(Path(temp))
        subprocess.run(["tar", "-xf", archive, "-C", temp, "--occurrence=1",
                        *(path.relative_to(temp) for path in options[1::2])], check=True)
        listing = suites(*options)
    require(len(listing) == len(binaries) and binaries == {s["binary-path"] for s in listing.values()},
            "Cargo and Nextest binaries differ")
    cargo = {}
    for key, suite in listing.items():
        binary = suite["binary-path"]
        names = libtest(binary)
        ignored = libtest(binary, "--ignored")
        require(ignored <= names, f"unknown ignored test in {key}")
        cargo[key] = {name: name in ignored for name in names}
    require(cargo == inventory(listing), "Cargo and Nextest inventories differ")
    require_fixtures(cargo)
    publish(directory, "manifest", {"context": binding, "archive_sha256": sha(archive),
                                    "archive_bytes": archive.stat().st_size,
                                    "build_seconds": elapsed, "inventory": cargo})



PARTS = ("1", "2", "baseline")
MEASUREMENTS = {
    ("fleetiq-server", "tcp_ingestion::tests::measured::measured_bounded_tcp_envelope"): "ingestion",
    ("fleetiq-postgres::alert_lifecycle", "measured::measured_retained_history_selection"): "alert-selection",
}


def require_fixtures(tests):
    for binary, name in MEASUREMENTS:
        require(tests.get(binary, {}).get(name) is False,
                f"missing or ignored measured fixture: {binary}::{name}")


def checked(path, expected):
    require(path.is_file() and sha(path) == ENV[expected], f"missing or tampered {path}")
    return json.loads(path.read_text())


def manifest_for(directory, job):
    manifest = checked(directory / "manifest.json", "MANIFEST_SHA256")
    require(manifest["context"] == context(job), "wrong producer, revision, run, workspace or build settings")
    require_fixtures(manifest["inventory"])
    return manifest


def files(directory):
    return {path.relative_to(directory).as_posix() for path in directory.rglob("*") if path.is_file()}


def measurements(passed, destination, copy=False):
    hashes = {}
    for test, name in MEASUREMENTS.items():
        if test not in passed:
            continue
        folder = f"{name}-measurements"
        source = TARGET if copy else destination
        paths = list((source / folder).glob("*.json"))
        require(len(paths) == 1, f"expected one {name} measurement")
        path = paths[0]
        require(json.loads(path.read_text())["schema"] == f"fleetiq.{name}-measurement.v1",
                f"wrong {name} measurement schema")
        relative = path.relative_to(source)
        if copy:
            (destination / folder).mkdir(parents=True)
            shutil.copyfile(path, destination / relative)
        hashes[relative.as_posix()] = sha(path)
    return hashes


def run(directory, part, destination):
    require(part in PARTS, "unknown partition")
    job = f"{JOB}-{part}"
    manifest = manifest_for(directory, job)
    archive = directory / "tests.tar.zst"
    require(files(directory) == {"manifest.json", "tests.tar.zst"}
            and sha(archive) == manifest["archive_sha256"], "missing or tampered archive")
    # env! paths for child processes and measurements must resolve to this
    # extraction, never the producer's target or a restored cache.
    require(not TARGET.exists() and not TARGET.is_symlink(), "worker needs a fresh target")
    options = [] if part == "baseline" else ["--partition", f"slice:{part}/2"]
    start = time.monotonic()
    listing = suites("--archive-file", archive, "--extract-to", ROOT, *options)
    require(inventory(listing) == manifest["inventory"], "archive discovery differs from Cargo")
    selected = {}
    for key, suite in listing.items():
        for name, case in suite["testcases"].items():
            if case["filter-match"]["status"] == "matches":
                event = f"{suite['package-name']}::{suite['binary-name']}${name}"
                require(event not in selected and not case["ignored"], f"ambiguous or ignored test: {event}")
                selected[event] = (key, name)
    require(selected, "empty partition")
    listed = time.monotonic()
    ENV["NEXTEST_EXPERIMENTAL_LIBTEST_JSON"] = "1"
    events = output(*NEXT, "run", "--profile", "ci", *metadata(ROOT), *options,
                    "--message-format", "libtest-json-plus")
    elapsed = time.monotonic() - listed
    passed = set()
    for event in map(json.loads, events.splitlines()):
        if event["type"] == "test" and event["event"] == "ok":
            name = event["name"]
            require(name in selected, f"duplicate or unexpected pass: {name}")
            passed.add(selected.pop(name))
    require(not selected, f"missing test results: {list(selected)[:5]}")
    if part == "baseline":
        require(MEASUREMENTS.keys() <= passed, "missing baseline measurement")
    publish(destination, "result", {
        "job": job, "manifest_sha256": ENV["MANIFEST_SHA256"], "passed": sorted(passed),
        "measurements": measurements(passed, destination, copy=True),
        "extract_list_seconds": listed - start, "execution_seconds": elapsed,
    })


def verify(directory, results):
    if ENV.get("GITHUB_ACTIONS") == "true" or "NEEDS_JSON" in ENV:
        needs = json.loads(ENV["NEEDS_JSON"])
        jobs = ["rust-isolation" if ISOLATED else "rust-tests", f"{JOB}-build",
                *(f"{JOB}-{part}" for part in PARTS)]
        for job in jobs:
            require(needs.get(job, {}).get("result") == "success", f"missing or unsuccessful job: {job}")
    require(files(directory) == {"manifest.json"}, "expected only manifest.json")
    manifest = manifest_for(directory, f"{JOB}-verify")
    expected = {(key, name) for key, tests in manifest["inventory"].items()
                for name, ignored in tests.items() if not ignored}
    runs = {}
    timings = {}
    for part, folder in zip(PARTS, results, strict=True):
        result = checked(folder / "result.json", f"RESULT_{part.upper()}_SHA256")
        require(result["job"] == f"{JOB}-{part}" and result["manifest_sha256"] == ENV["MANIFEST_SHA256"],
                f"wrong receipt for {part}")
        passed = set(map(tuple, result["passed"]))
        require(passed and len(passed) == len(result["passed"]), f"empty or duplicate results in {part}")
        hashes = measurements(passed, folder)
        require(hashes == result["measurements"] and files(folder) == {"result.json", *hashes},
                f"unexpected or tampered evidence for {part}")
        runs[part] = passed
        timings[part] = result["execution_seconds"]
    require(not runs["1"] & runs["2"], "shards overlap")
    require(runs["1"] | runs["2"] == runs["baseline"] == expected, "incomplete or unexpected test coverage")
    print(json.dumps({"passed": len(expected), "shards": [len(runs["1"]), len(runs["2"])],
                      "execution_seconds": timings, "skew_seconds": abs(timings["1"] - timings["2"]),
                      "build_seconds": manifest["build_seconds"], "archive_bytes": manifest["archive_bytes"]}))


if __name__ == "__main__":
    for key in list(ENV):
        if key.startswith("NEXTEST_"):
            del ENV[key]
    base = Path(sys.argv[3]) if ISOLATED else ROOT
    command, directory, *args = sys.argv[4:] if ISOLATED else sys.argv[1:]
    directory = base / directory
    if command != "verify":
        require(output(*NEXT, "--version").startswith(f"cargo-nextest {NEXTEST_VERSION} "), "wrong Nextest version")
    if command == "build" and not args:
        build(directory)
    elif command == "run" and len(args) == 2:
        run(directory, args[0], base / args[1])
    elif command == "verify" and len(args) == 3:
        verify(directory, [base / arg for arg in args])
    else:
        sys.exit("expected build DIR | run DIR 1|2|baseline OUT | verify DIR OUT1 OUT2 BASELINE")
