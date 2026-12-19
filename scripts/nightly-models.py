"""Run locked application tests and publish only synthetic, typed evidence."""

from contextlib import ExitStack, suppress
from datetime import datetime, timezone
from functools import partial
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

REPORT = Path("target/nightly-models/report.json")
OWNER = "@stanimirivanov"
PROPERTY_SUITES = {"strict_text_properties": 5, "aggregate_properties": 7}


def test_blocks(output):
    # Serial libtest with merged stderr keeps each witness with its own test.
    for block in re.split(r"(?m)^test ", output)[1:]:
        name, separator, body = block.partition(" ... ")
        if separator and re.fullmatch(r"(?:first_receipt_trace::)?[a-z_]{1,100}", name):
            yield name, body


def property_evidence(output, seed):
    required = ("test_cases: 256,", f"seed: Some({seed}),", "database: Disabled,",
                "nondeterminism_strictness: Error,", "phases: [Generate, Target, Shrink],",
                "print_blob: true,", "backend: Default")
    results = {}
    for name, body in test_blocks(output):
        settings = body.partition("\n")[0]
        verified = settings.startswith("Hegel exploration Settings {") and all(
            item in settings for item in required)
        count = re.search(r" - (\d{1,6}) passing, (\d{1,6}) failing, and \d+ invalid test cases", body)
        passing = int(count[1]) if count else 0
        ok = (verified and passing == 256 and count[2] == "0"
              and "Stopped because settings.test_cases=256\nok\n" in body)
        result = {"settings_verified": verified, "passing": passing, "ok": ok}
        blob = re.search(r'(?m)^ +#\[hegel::reproduce_failure\("([A-Za-z0-9+/]{1,8192}={0,2})"\)\]$', body)
        if blob:
            result["reproduce_failure"] = blob[1]
        results[name] = result
    return results


TRACES = {
    "first_receipt_trace::replays_contested_exact_first_receipt": "exact",
    "first_receipt_trace::replays_contested_conflicting_first_receipt": "conflict",
    "first_receipt_trace::rejects_incorrect_contested_retry_outcome": "control",
}
FIELDS = {
    "phase": ("initial", "first_parked", "retry_waiting", "committed"),
    "retry": ("exact", "conflict"),
    "receipt": ("absent", "original_at_1000_ms", "unexpected_durable_receipt"),
    "first_result": ("pending", "appended", "unexpected_first_receipt"),
    "retry_result": ("pending", "appended", "already_present", "identity_collision", "unexpected_retry_receipt"),
}


def state(raw):
    return {key: raw[key] if raw[key] in allowed else "unexpected"
            for key, allowed in FIELDS.items() if key in raw}


def trace_evidence(output):
    results = {}
    for name, body in test_blocks(output):
        if name not in TRACES:
            continue
        kind = TRACES[name]
        result = results[kind] = {"ok": False}
        trace = re.search(r"first receipt trace \((exact|conflict)\): (\[.*\]) in (\d+)ms", body)
        if trace:
            states = [state(item) for item in json.loads(trace[2])]
            result.update(states=states, duration_ms=int(trace[3]))
            retry = "exact" if kind == "control" else kind
            outcome = "already_present" if retry == "exact" else "identity_collision"
            result["ok"] = (
                trace[1] == retry and "\nok\n" in body
                and tuple(s.get("phase") for s in states) == FIELDS["phase"]
                and all(s.get("retry") == retry for s in states)
                and states[-1].get("first_result") == "appended"
                and states[-1].get("retry_result") == outcome
                and states[-1].get("receipt") == "original_at_1000_ms"
                and all(s.get("receipt") == "absent" and s.get("first_result") == "pending"
                        and s.get("retry_result") == "pending" for s in states[:-1])
            )
        # libtest escapes the JSON in a returned Error, unlike the passing control.
        mismatch = re.search(r"model mismatch at step ([0-3]): expected (\{.*?\}), observed (\{.*?\})",
                             body.replace(r'\"', '"'))
        if mismatch:
            result["mismatch"] = {"step": int(mismatch[1]), "expected": state(json.loads(mismatch[2])),
                                  "observed": state(json.loads(mismatch[3]))}
        if kind == "control":
            result["ok"] &= bool(mismatch and mismatch[1] == "3" and "negative control rejected:" in body
                                 and result["mismatch"]["expected"].get("retry_result") == "already_present"
                                 and result["mismatch"]["observed"].get("retry_result") == "appended")
        elif mismatch:
            result["ok"] = False
    return results


def execute(suite, seed):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("HEGEL_", "FLEETIQ_HEGEL_"))}
    if suite in PROPERTY_SUITES and seed is not None:
        package, budget, expected = "fleetiq-domain", 240, PROPERTY_SUITES[suite]
        env.update(FLEETIQ_HEGEL_SEED=str(seed), HEGEL_STATISTICS="1")
        filters = []
        evidence = partial(property_evidence, seed=seed)
    elif suite == "accepted_message_log" and seed is None:
        package, budget, expected = "fleetiq-postgres", 720, len(TRACES)
        filters = ["--ignored", "first_receipt_trace::"]
        evidence = trace_evidence
    else:
        raise ValueError("Unexpected nightly suite or seed")
    command = ["timeout", "--kill-after=10", str(budget), "cargo", "test", "--locked",
               "-p", package, "--test", suite, "--", "--nocapture", "--test-threads=1", *filters]
    started = time.monotonic()
    process = subprocess.run(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                             text=True, errors="replace")
    result = {"suite": suite, "seed": seed, "timeout_seconds": budget, "exit": process.returncode,
              "seconds": round(time.monotonic() - started, 3), "ok": False}
    try:
        cases = evidence(process.stdout)
    except (ValueError, TypeError, RecursionError):
        return result
    result["cases"] = cases
    result["ok"] = (process.returncode == 0 and len(cases) == expected
                    and all(case["ok"] for case in cases.values())
                    and f"test result: ok. {expected} passed; 0 failed; 0 ignored;" in process.stdout)
    return result


def run(raw):
    # Pin each directory so neither cleanup nor later writes follow a replaced path.
    with ExitStack() as stack:
        directory = None
        for part in REPORT.parent.parts:
            try:
                with suppress(FileExistsError):
                    os.mkdir(part, dir_fd=directory)
                directory = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=directory)
            except OSError as error:
                raise SystemExit(f"Unsafe report directory or unavailable storage: {error}") from error
            stack.callback(os.close, directory)
        with suppress(FileNotFoundError):
            os.unlink(REPORT.name, dir_fd=directory)
        return explore(raw, directory)


def write_report(report, directory):
    # Exclusive creation also rejects links to existing files between checkpoints.
    with suppress(FileNotFoundError):
        os.unlink(REPORT.name, dir_fd=directory)
    fd = os.open(REPORT.name, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600, dir_fd=directory)
    with os.fdopen(fd, "w") as stream:
        json.dump(report, stream, indent=2)
        stream.write("\n")


def explore(raw, directory):
    event = "local"
    if os.getenv("GITHUB_ACTIONS") == "true":
        event = os.getenv("GITHUB_EVENT_NAME")
        if (os.getenv("GITHUB_REPOSITORY") != "stanimirivanov/fleetiq-platform"
                or os.getenv("GITHUB_REF") != "refs/heads/main"
                or event not in ("schedule", "workflow_dispatch")):
            raise SystemExit("Expected trusted main schedule or replay")
        if event == "schedule":
            raw = str(1000 + 2 * (int(os.environ["GITHUB_RUN_ID"]) % 2_000_000_000))
    if not re.fullmatch(r"[1-9][0-9]{0,9}", raw) or int(raw) > 4294967294:
        raise SystemExit("Expected a decimal base seed in 1..4294967294")
    base = int(raw)
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    if not re.fullmatch("[a-f0-9]{40}", revision) or revision != os.getenv("GITHUB_SHA", revision):
        raise SystemExit("Unexpected checkout revision")
    report = {"revision": revision, "owner": OWNER, "event": event, "base_seed": base,
              "cases_per_property": 256, "status": "incomplete", "runs": []}
    plan = [(suite, seed) for seed in (base, base + 1) for suite in PROPERTY_SUITES]
    plan.append(("accepted_message_log", None))
    print(f"Replay {revision} with python3 scripts/nightly-models.py run {base} (owner {OWNER})", flush=True)
    for suite, seed in plan:
        write_report(report, directory)
        result = execute(suite, seed)
        report["runs"].append(result)
        print(suite, seed, "passed" if result["ok"] else "failed", result["seconds"], "seconds", flush=True)
    passed = all(result["ok"] for result in report["runs"])
    report["status"] = "passed" if passed else "failed"
    write_report(report, directory)
    return 0 if passed else 1


def scheduled_success(runs, today):
    return any(run["event"] == "schedule" and run["head_branch"] == "main"
               and run["created_at"].startswith(today + "T") and run["conclusion"] == "success"
               for run in runs)


def audit():
    today = datetime.now(timezone.utc).date().isoformat()
    endpoint = ("repos/stanimirivanov/fleetiq-platform/actions/workflows/nightly-models.yml/runs"
                f"?event=schedule&branch=main&created={today}")
    response = subprocess.run(["gh", "api", endpoint], capture_output=True, timeout=60)
    if response.returncode:
        raise SystemExit(f"Cannot verify scheduled models for {today} UTC. Owner {OWNER}")
    if not scheduled_success(json.loads(response.stdout)["workflow_runs"], today):
        raise SystemExit(f"Missing successful scheduled models for {today} UTC. Owner {OWNER}")
    print(f"Verified scheduled models for {today} UTC")


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "run":
        sys.exit(run(sys.argv[2]))
    if sys.argv[1:] == ["audit"]:
        audit()
    else:
        sys.exit("Usage: python3 scripts/nightly-models.py run BASE_SEED | audit")
