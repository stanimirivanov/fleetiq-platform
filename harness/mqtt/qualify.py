"""Qualify the pinned CANRover software path using only fresh, synthetic lab state."""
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
from qualification_faults import exercise as faults, subscriber
from qualification_inspect import T6, commission, inspect
from qualification_profile import BATTERY, CASES, SNAPSHOTS, decoded, verify_sender, verify_snapshots
from run import REVISION as FIXTURE
from simulator import simulator
from state import ADAPTER


def forward_tls(listener, host, deadline, live):
    sender, _ = listener.accept()
    with sender, socket.create_connection((host, 8883), timeout=5) as broker:
        sender.settimeout(5)
        while True:
            remaining = deadline - time.monotonic()
            require(remaining > 0, "sender deadline")
            ready, _, _ = select.select([sender, broker, live.stdout], [], [], remaining)
            require(ready, "sender progress")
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
        for _ in range(3 if name == "journal-replay" else 1):
            forward_tls(endpoint.listener, endpoint.host, deadline, live)
        code = sender.wait(timeout=5)
        result = json.loads(sender.stdout.read())
        journal = json.loads((state / "private-qualification/checkpoint.json").read_text())
        require(sha256(journal["body"].encode()).hexdigest() == journal["checksum"],
                "sender journal checksum")
        verify_sender(CASES[name], result, json.loads(journal["body"]))
        require(code == 0, "sender exit")


def replay_live_copy(endpoint):
    with endpoint.publisher() as peer:
        probe(peer, "tlm/live", bytes.fromhex(T6["publish_cbor_hex"]), qos=0)
        no_receipt(peer[0])
        probe(peer, "evt", bytes.fromhex(BOOT["publish_cbor_hex"]))
        send(peer[0], 0x40, check_receipt(read(peer[0]), endpoint.version))
        no_receipt(peer[0])


def catch_up(name, db, binaries, worker_url):
    def drain():
        run_quiet("restricted consumer", [binaries / "examples/application_consumer"],
                  env={"DATABASE_URL": worker_url}, timeout=30)

    expected = 2 if CASES[name] == BATTERY else 5
    require(sql(db, PENDING) == f"{expected}|{expected}|0", "application offline at receipt")
    if expected == 5:
        with process(PSQL, db) as lock:
            lock.stdin.write(b"""BEGIN; SELECT ring_sequence FROM ingestion.canrover_events
                JOIN ingestion.canrover_application_progress p USING (tenant_id, message_id)
                WHERE ring = 'e' AND ring_sequence = 1131 FOR UPDATE OF p;
""")
            expect_line(lock.stdout, b"1131")
            drain()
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
        drain()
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


def exercise(cli, binaries, state, endpoint, name, db, url, worker_url, compose):
    lab = endpoint.lab
    for source in (binaries / "examples/boot_subscriber", binaries / "fleetiq-protocol-live"):
        shutil.copy(source, state / source.name)
    (lab / "session").mkdir()
    commission(db)
    audit(lab)
    command = [state / "boot_subscriber", endpoint.host, "--normaliser"]
    if name == "boot-faults":
        return faults(cli, binaries, state, endpoint, command, db, url, worker_url, compose)
    case = CASES[name]
    with consumer(lab, endpoint.host) as reader, subscriber(command, {"DATABASE_URL": url}, lab) as live:
        until(db, ADAPTER, "1|subscribed")
        publish(cli, state, endpoint, name, live)
        until(db, "SELECT count(*) FROM ingestion.canrover_snapshots", str(case.snapshots))
        verify_snapshots(name, sql(db, SNAPSHOTS))
        if case == BATTERY:
            replay_live_copy(endpoint)
        decoded(name, db, reader, state / "outputs.db")
    require(live.returncode == 0 and sql(db, ADAPTER) == "1|disconnected", "subscriber fenced")
    catch_up(name, db, binaries, worker_url)
    inspect(name, binaries / "fleetiq-server", db, url)


class CaseFailure(Exception):
    pass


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
                exercise(cli, binaries, Path(state), endpoint, name, db, url, worker_url, compose)
        return sha256(artifact).hexdigest()


RUNTIME = "1a2882230682e9e51df73977543eb3d64c336c54"
CANROVER = "cd8a61068cdb5c573c13933947fbb4cfdf6633b9"


def manifest(binaries):
    def git(*args):
        return run_quiet("platform source", ["git", "--no-replace-objects", *args],
                         env={"PATH": os.environ["PATH"]}, stdout=subprocess.PIPE,
                         text=True, timeout=30).strip()

    inputs = ("crates", "packages", "migrations", "contracts/mqtt", "Cargo.toml", "Cargo.lock",
              ".cargo", ".sqlx", "rust-toolchain.toml")
    git("diff", "--quiet", RUNTIME, "--", *inputs)
    require(not git("ls-files", "--others", "--exclude-standard", "--", *inputs),
            "untracked platform input")
    candidate = git("rev-parse", "--verify", "HEAD")
    dirty = git("status", "--porcelain", "--untracked-files=normal", "--", "harness/mqtt")
    artifacts = {}
    for name in ("fleetiq-server", "fleetiq-protocol-live", "fleetiq-protocol-admission",
                 "examples/boot_subscriber", "examples/application_consumer", "examples/componentize"):
        with (binaries / name).open("rb") as stream:
            artifacts[name] = file_digest(stream, "sha256").hexdigest()
    guest = Path("target/telemetry-guest/wasm32-unknown-unknown/release/fleetiq_canrover.wasm")
    with guest.open("rb") as stream:
        artifacts[guest.name] = file_digest(stream, "sha256").hexdigest()
    print(json.dumps(dict(platform=RUNTIME, simulator=REVISION, fixture=FIXTURE, canrover=CANROVER,
                          profile=git("rev-parse", RUNTIME + ":contracts/mqtt/canrover/v1"),
                          runner=None if dirty else candidate, sha256=artifacts)))
    return not dirty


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
                          accepted=1, quarantined=2, rollback="drained")
        else:
            case = CASES[name]
            report.update(receipts=case.receipts, originals=len(case.events) + len(case.telemetry),
                          application="drained", inspect="passed", other_tenant=403)
    print(json.dumps(dict(report, cleanup="passed")))


def main():
    required = ("FLEETIQ_SIMULATOR", "FLEETIQ_DEPLOY", "DATABASE_URL")
    require(len(sys.argv) == 2 and os.getuid() and all(os.environ.get(key) for key in required),
            "check qualification prerequisites")
    binaries = Path(sys.argv[1]).resolve(strict=True)
    os.umask(0o077)
    clean = manifest(binaries)
    results = []
    with simulator(REVISION) as cli:
        for version in ("3.1.1", "5.0"):
            for name in ("boot-faults", *CASES):
                with outcome(version, name) as result:
                    result["component_sha256"] = run(cli, binaries, version, name)
                results.append(result["status"])
    require(all(status == "passed" for status in results), "incomplete CANRover case matrix")
    require(clean, "uncommitted runner cannot supply qualification evidence")
    print("Both CANRover software versions and cleanup passed")


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminate)
    try:
        main()
    except Exception as error:
        raise SystemExit(f"CANRover qualification incomplete ({type(error).__name__})") from None
