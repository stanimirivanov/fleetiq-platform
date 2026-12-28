from contextlib import contextmanager
from hashlib import file_digest, sha256
import json
import os
from pathlib import Path
import select
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from application import CURRENT, HISTORY, PENDING, isolated_database
from boot import BOOT, REVISION, Endpoint, check_receipt, terminate
from fms import DEVICE, admission, publish as probe
from ingest import (PSQL, component, expect_line, laboratory, no_receipt, process, read, require,
                    run_quiet, send, sql, until)
from normaliser import audit, configure_output, consumer
from qualification_faults import Assignment, exercise as faults, fence
from qualification_inspect import T6, commission, inspect
from qualification_profile import BATTERY, CASES, SNAPSHOTS, decoded, verify_sender, verify_snapshots
from run import REVISION as FIXTURE
from simulator import simulator
from state import ADAPTER


class CaseFailure(Exception):
    pass


def sender_result(code, raw):
    exits = {"complete": 0, "incomplete": 3, "cancelled": 130, "quarantined": 3}
    try:
        result = json.loads(raw)
    except (ValueError, RecursionError):
        raise CaseFailure("failed", "malformed sender report") from None
    require(isinstance(result, dict) and result.keys() == {"status", "accepted"}
            and isinstance(result["status"], str) and result["status"] in exits
            and type(result["accepted"]) is int and result["accepted"] >= 0, "malformed sender report")
    status = result["status"]
    require(exits[status] == code, "sender exit mismatch")
    if status in ("incomplete", "cancelled"):
        raise CaseFailure("incomplete", "sender " + status)
    require(status == "complete", "unexpected sender quarantine")
    return result


def forward_tls(listener, host, deadline, live):
    sender, _ = listener.accept()
    with sender, socket.create_connection((host, 8883), timeout=5) as broker:
        sender.settimeout(5)
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError()
            ready, _, _ = select.select([sender, broker, live.stdout], [], [], remaining)
            if not ready:
                raise TimeoutError()
            if live.stdout in ready:
                code = live.wait(timeout=5)
                raise SystemExit(f"MQTT drill failed: subscriber stopped during publication (exit {code})")
            for source in ready:
                data = source.recv(16384)
                if not data:
                    return
                (broker if source is sender else sender).sendall(data)


def publish(cli, state, endpoint, name, live):
    port = endpoint.listener.getsockname()[1]
    config = state / "config.json"
    lab = endpoint.lab
    config.write_text(json.dumps(dict(scenario=name, version=endpoint.version, port=port,
                                      ca=(lab / "ca.crt").read_text(),
                                      cert=(lab / f"{DEVICE}.crt").read_text(),
                                      key=(lab / f"{DEVICE}.key").read_text())))
    command = ["node", cli, "canrover-qualify", "--config", config,
               "--allow-test-target", f"127.0.0.1:{port}"]
    with process(command, {"PATH": os.environ["PATH"]}) as sender:
        deadline = time.monotonic() + 50
        expected = 3 if name == "journal-replay" else 1
        connections = 0
        while connections < expected:
            ready, _, _ = select.select([endpoint.listener, sender.stdout], [], [], 10)
            if sender.stdout in ready:
                break
            if not ready:
                raise TimeoutError()
            forward_tls(endpoint.listener, endpoint.host, deadline, live)
            connections += 1
        result = sender_result(sender.wait(timeout=5), sender.stdout.read())
        require(connections == expected, "sender connections")
        journal = json.loads((state / "private-qualification/checkpoint.json").read_text())
        require(sha256(journal["body"].encode()).hexdigest() == journal["checksum"],
                "sender journal checksum")
        verify_sender(CASES[name], result, json.loads(journal["body"]))


def replay_live_copy(endpoint):
    with endpoint.publisher() as peer:
        probe(peer, "tlm/live", bytes.fromhex(T6["publish_cbor_hex"]), qos=0)
        no_receipt(peer[0])
        probe(peer, "evt", bytes.fromhex(BOOT["publish_cbor_hex"]))
        send(peer[0], 0x40, check_receipt(read(peer[0]), endpoint.version))
        no_receipt(peer[0])


def catch_up(name, assignment):
    db = assignment.db
    expected = 2 if CASES[name] == BATTERY else 5
    require(sql(db, PENDING) == f"{expected}|{expected}|0", "application offline at receipt")
    if expected == 5:
        with process(PSQL, db) as lock:
            lock.stdin.write(b"""BEGIN; SELECT ring_sequence FROM ingestion.canrover_events
                JOIN ingestion.canrover_application_progress p USING (tenant_id, message_id)
                WHERE ring = 'e' AND ring_sequence = 1131 FOR UPDATE OF p;
""")
            expect_line(lock.stdout, b"1131")
            assignment.drain()
            waiting = sql(db, """SELECT ring, ring_sequence FROM ingestion.canrover_events
                JOIN ingestion.canrover_application_progress USING (tenant_id, message_id)
                WHERE available_at IS NOT NULL""")
            require(sql(db, PENDING) == "5|1|4" and waiting == "e|1131" and not sql(db, CURRENT),
                    "late E1131 still pending")
            lock.stdin.write(b"ROLLBACK; SELECT 1;\n")
            expect_line(lock.stdout, b"1")
    events = ("device.boot\ndevice.boot\nqueue.dropped\ndevice.boot\nqueue.reset"
              if name == "journal-replay" else "device.boot\nclock.anchor")
    for _ in range(2):
        assignment.drain()
        require(sql(db, PENDING) == f"{expected}|0|{expected}", "one application completion per input")
        require(sql(db, """SELECT event_key FROM ingestion.canrover_application_results
                            JOIN ingestion.canrover_application_inputs USING (tenant_id, message_id)
                            WHERE event_key IS NOT NULL ORDER BY boot, ring_sequence""") == events,
                "original event sequence")
        if name == "offline-application":
            require(sql(db, HISTORY) == """412|1131|1131|can.bus_off|0|t|1798106430100
412|1132|1131|can.bus_off|0|f|1798106434300""" and not sql(db, CURRENT), "no reopened alarm")
            require(sql(db, """SELECT source_ms, uptime_seconds, dropped FROM ingestion.canrover_application_results
                                WHERE uptime_seconds IS NOT NULL""") == "1798107300000|1632|0",
                    "one diagnostic")


def exercise(cli, name, assignment):
    endpoint, db = assignment.endpoint, assignment.db
    state, binaries = assignment.state, assignment.binaries
    lab = endpoint.lab
    for source in (binaries / "examples/boot_subscriber", binaries / "fleetiq-protocol-live"):
        shutil.copy(source, state / source.name)
    (lab / "session").mkdir()
    commission(db)
    audit(lab)
    if name == "boot-faults":
        return faults(cli, assignment)
    case = CASES[name]
    with consumer(lab, endpoint.host) as reader, assignment.subscriber() as live:
        until(db, ADAPTER, "1|subscribed")
        publish(cli, state, endpoint, name, live)
        until(db, "SELECT count(*) FROM ingestion.canrover_snapshots", str(case.snapshots))
        verify_snapshots(name, sql(db, SNAPSHOTS))
        if case == BATTERY:
            replay_live_copy(endpoint)
        decoded(name, db, reader, state / "outputs.db")
    require(live.returncode == 0 and sql(db, ADAPTER) == "1|disconnected", "subscriber fenced")
    if name == "offline-application":
        fence(assignment.compose)
        require(sql(db, PENDING) == "5|5|0", "work preserved behind broker fence")
        assignment.retire()
        assignment.denied_restart()
    catch_up(name, assignment)
    inspect(name, binaries / "fleetiq-server", db, assignment.url)


def deadline(_signum, _frame):
    raise TimeoutError()


@contextmanager
def attempt():
    previous = signal.signal(signal.SIGALRM, deadline)
    signal.alarm(180)
    try:
        yield
    except SystemExit as error:
        label = str(error.code)
        if not label.startswith("MQTT "):
            raise
        if label.startswith("MQTT drill failed: "):
            raise CaseFailure("failed", label.removeprefix("MQTT drill failed: ")) from None
        raise CaseFailure("incomplete", label) from None
    except (TimeoutError, subprocess.TimeoutExpired) as error:
        raise CaseFailure("incomplete", type(error).__name__) from None
    finally:
        signal.alarm(0)
        signal.signal(signal.SIGALRM, previous)


def run(cli, binaries, version, name):
    with (tempfile.TemporaryDirectory(dir="/dev/shm", prefix="fms-") as directory,
          tempfile.TemporaryDirectory(dir="/var/tmp", prefix="fms-state-") as state,
          socket.create_server(("127.0.0.1", 0), backlog=1) as listener):
        listener.settimeout(10)
        lab = Path(directory)
        artifact = component(lab, binaries, canrover=True, guest_dir="target/telemetry-guest")
        (lab / "digest").write_bytes(sha256(artifact).digest())
        with (isolated_database(binaries, artifact) as (db, url, worker_url),
              laboratory(lab, DEVICE, localhost=True, consumer=True) as (host, compose)):
            configure_output(lab)
            compose("up", "-d", "--wait", "broker")
            admission(lab, host)
            endpoint = Endpoint(lab, host, version, listener)
            with attempt():
                assignment = Assignment(endpoint, binaries, Path(state), db, url, worker_url, compose)
                exercise(cli, name, assignment)
        return sha256(artifact).hexdigest()


RUNTIME = "1a2882230682e9e51df73977543eb3d64c336c54"
CANROVER = "cd8a61068cdb5c573c13933947fbb4cfdf6633b9"


def manifest(binaries):
    def git(*args):
        return run_quiet("platform source", ["git", "--no-replace-objects", "--no-optional-locks", *args],
                         env={"PATH": os.environ["PATH"]}, stdout=subprocess.PIPE,
                         text=True, timeout=30).strip()

    root = Path.cwd()
    require(Path(__file__).resolve() == root / "harness/mqtt/qualify.py"
            and Path(git("rev-parse", "--show-toplevel")).resolve() == root, "runner checkout")
    require(not git("status", "--porcelain", "--untracked-files=all", "--ignore-submodules=none"),
            "dirty platform checkout")
    inputs = ("crates", "packages", "migrations", "contracts/mqtt", "Cargo.toml", "Cargo.lock",
              ".cargo", ".sqlx", "rust-toolchain.toml")
    git("diff", "--quiet", RUNTIME, "--", *inputs)
    require(not git("ls-files", "--others", "--exclude-standard", "--", *inputs),
            "untracked platform input")
    candidate = git("rev-parse", "--verify", "HEAD")
    profile = git("rev-parse", candidate + ":contracts/mqtt/canrover/v1")
    require(profile == git("rev-parse", RUNTIME + ":contracts/mqtt/canrover/v1"), "reviewed profile")
    artifacts = {}
    for name in ("fleetiq-server", "fleetiq-protocol-live", "fleetiq-protocol-admission",
                 "fleetiq-protocol-decode", "examples/boot_subscriber", "examples/application_consumer",
                 "examples/componentize"):
        with (binaries / name).open("rb") as stream:
            artifacts[name] = file_digest(stream, "sha256").hexdigest()
    guest = Path("target/telemetry-guest/wasm32-unknown-unknown/release/fleetiq_canrover.wasm")
    with guest.open("rb") as stream:
        artifacts[guest.name] = file_digest(stream, "sha256").hexdigest()
    return dict(platform=RUNTIME, simulator=REVISION, fixture=FIXTURE, canrover=CANROVER,
                profile=profile, runner=candidate, sha256=artifacts)


@contextmanager
def outcome(version, name):
    report = dict(version=version, scenario=name)
    try:
        yield report
    except CaseFailure as error:
        status, check = error.args
        report.update(status=status, check=check)
    except BaseException:
        print(json.dumps(dict(report, status="incomplete", cleanup="unconfirmed")))
        raise
    else:
        report.update(status="passed")
        if name == "boot-faults":
            report.update(pending_after=["database-interruption", "receipt-loss", "wrong-digest"],
                          accepted=1, quarantined=2, revocation="denied", application="drained")
        else:
            case = CASES[name]
            report.update(receipts=case.receipts, originals=len(case.events) + len(case.telemetry),
                          application="drained", inspect="passed", other_tenant=403)
            if name == "offline-application":
                report.update(rollback="broker-stopped-route-retired-work-drained")
    print(json.dumps(dict(report, cleanup="passed")))


def main():
    required = ("FLEETIQ_SIMULATOR", "FLEETIQ_DEPLOY", "DATABASE_URL")
    require(len(sys.argv) == 2 and os.getuid() and all(os.environ.get(key) for key in required),
            "check qualification prerequisites")
    binaries = Path(sys.argv[1]).resolve(strict=True)
    os.umask(0o077)
    qualify(binaries)


def qualify(binaries):
    before = manifest(binaries)
    print(json.dumps(before))
    results = []
    with simulator(REVISION) as cli:
        for version in ("3.1.1", "5.0"):
            for name in ("boot-faults", *CASES):
                with outcome(version, name) as result:
                    result["component_sha256"] = run(cli, binaries, version, name)
                results.append(result["status"])
    require(all(status == "passed" for status in results), "incomplete CANRover case matrix")
    require(manifest(binaries) == before, "platform source or supplied builds changed")
    print("Both CANRover software versions and cleanup passed")


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminate)
    try:
        main()
    except Exception as error:
        raise SystemExit(f"CANRover qualification incomplete ({type(error).__name__})") from None
