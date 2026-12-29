"""Accelerated J1–J4 server rehearsal. No external profile or platform installation."""
from collections import Counter
from contextlib import ExitStack, contextmanager
from hashlib import sha256
import json
import os
from pathlib import Path
import secrets
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import uuid

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from boot import BOOT, subscriber, terminate
from canrover import cbor, publication, receipt, recovery, typed_record
from fms import ACK, DEVICE, admission, publish, publisher
from ingest import (PSQL, WAITERS, expect_line, no_receipt, prepared_laboratory,
                    process, read, receipt_number, require, send, sql, until)
from joint import database
from normaliser import RECORD, TLM, audit, configure_output, consumer, receive, release
from run import run_quiet
from state import ADAPTER, SAMPLES

TIMINGS = "SELECT count(*) FROM ingestion.canrover_receipt_timings"


@contextmanager
def postgres():
    env = dict(PATH=os.environ["PATH"], POSTGRES_PASSWORD=secrets.token_hex(24))

    def docker(*args):
        return run_quiet("local database", ["docker", "--host", "unix:///var/run/docker.sock", *args],
                         env=env, stdout=subprocess.PIPE, text=True, timeout=30).strip()

    container = docker("run", "--pull=never", "--rm", "-d", "-e", "POSTGRES_PASSWORD",
                       "-p", "127.0.0.1::5432", "postgres:18.6-alpine3.23")
    try:
        port = int(docker("port", container, "5432/tcp").removeprefix("127.0.0.1:"))
        deadline = time.monotonic() + 30
        while subprocess.run(["docker", "--host", "unix:///var/run/docker.sock", "exec", container,
                              "pg_isready", "-h", "127.0.0.1", "-U", "postgres"], env=env,
                             capture_output=True, timeout=5).returncode:
            require(time.monotonic() < deadline, "PostgreSQL readiness")
            time.sleep(0.2)
        yield (f"postgres://postgres:{env['POSTGRES_PASSWORD']}@127.0.0.1:{port}/"
               "mqtt_joint_" + uuid.uuid4().hex)
    finally:
        docker("stop", container)


def encode(record):
    return cbor(typed_record(record))


def confirm(observed, peer, record, outcome="accepted"):
    key, stable = publication(record, encode(record))
    expected = receipt([[*key, outcome, sha256(stable).digest()[:16]]])
    number = receipt_number(read(peer[0]), "3.1.1", ACK, expected)
    send(peer[0], 0x40, number)
    observed[(*key, outcome)] += 1


COUNT = "SELECT count(*) FROM ingestion.canrover_events"
BOOT_EVENT = BOOT["record"]
QUEUED = dict(RECORD, sq=6)


def normal(observed, db, peer):
    for index, name in enumerate(("meta", "birth"), 1):
        state = SAMPLES[name]["display"]
        publish(peer, state["mt"], cbor(state), retained=True)
        until(db, "SELECT count(*) FROM ingestion.canrover_snapshots", str(index))
        no_receipt(peer[0])
    with process(PSQL, db) as gate:
        gate.stdin.write(b"BEGIN; LOCK ingestion.canrover_application_work IN SHARE MODE; SELECT 1;\n")
        expect_line(gate.stdout, b"1")
        publish(peer, "evt", encode(BOOT_EVENT))
        until(db, WAITERS.format("ingestion.canrover_application_work"), "1")
        no_receipt(peer[0])
        require(sql(db, COUNT) == "0", "no partial commit")
        release(gate)
        confirm(observed, peer, BOOT_EVENT)
    publish(peer, "tlm/live", encode(RECORD))
    confirm(observed, peer, RECORD)
    require(sql(db, COUNT) == "2" and sql(db, "SELECT count(*) FROM ingestion.canrover_normalisations") == "1",
            "committed T normalisation and E record")
    print("J1 verified post-commit T and E receipts", flush=True)


def catch_up(observed, db, peer, report):
    for sq in (2, 3, 5, 4):
        history = dict(RECORD, h=True, sq=sq)
        if sq == 2:
            del history["t0"]
            history.update(tq={"src": "none"}, m0=18500)
        publish(peer, "tlm/hist", encode(history))
        confirm(observed, peer, history)
        if sq == 3:
            result = report()
            require(not result["order_reversals"] and result["accepted"][-1]["last"] == 3
                    and result["accepted"][-1]["records"] == 3, "ordered history")
        if sq == 5:
            require(report()["accepted"][-1]["internal_gap_before"] == 1, "detect missing history")
    result = report()
    require(result["order_reversals"] == [dict(ring="t", boot=1, previous=5, ring_sequence=4)],
            "distinguish late gap fill from ordered history")
    first, second = result["accepted"]
    require(first["ring"] == "e" and second["ring"] == "t" and second["first"] == 1
            and second["last"] == 5 and second["history_first"] == 4, "contiguous catch-up")
    print("J2 verified publisher reconnect and history catch-up", flush=True)


def resume(observed, db, peer):
    until(db, ADAPTER, "2|subscribed")
    confirm(observed, peer, QUEUED)
    publish(peer, "recover", recovery(BOOT["identity"], bytes.fromhex(BOOT["digest_input_hex"])))
    confirm(observed, peer, BOOT_EVENT)
    require(sql(db, COUNT) == "7", "queued delivery and recovery on resume")
    print("J3 verified offline PUBACK, resumed receipt and recovery", flush=True)


def reboot(observed, db, peer):
    new_boot = dict(BOOT_EVENT, b=BOOT_EVENT["b"] + 1, sq=BOOT_EVENT["sq"] + 1)
    publish(peer, "evt", encode(new_boot))
    confirm(observed, peer, new_boot)
    repeat = dict(QUEUED, h=True)
    publish(peer, "tlm/hist", encode(repeat))
    confirm(observed, peer, repeat)
    require(sql(db, COUNT) == "8", "one durable winner per original")
    print("J4 verified new boot and deduplication of old history", flush=True)
    live_copy = dict(RECORD, sq=7)
    publish(peer, "tlm/live", encode(live_copy), qos=0)
    until(db, COUNT, "9")
    no_receipt(peer[0])
    publish(peer, "tlm/live", encode(live_copy))
    confirm(observed, peer, live_copy)
    conflict = dict(QUEUED, t0=QUEUED["t0"] - 1)
    publish(peer, "tlm/live", encode(conflict))
    confirm(observed, peer, conflict, "quarantined")
    no_receipt(peer[0])


def retry(root, host, server, env, db):
    with subscriber(server, env, root):
        until(db, ADAPTER, "3|subscribed")
        with publisher(root, host, 4) as peer, process(PSQL, db) as gate:
            gate.stdin.write(b"BEGIN; LOCK ingestion.canrover_application_work IN SHARE MODE; SELECT 1;\n")
            expect_line(gate.stdout, b"1")
            boot = dict(BOOT_EVENT, b=414, sq=1131)
            publish(peer, "evt", encode(boot))
            until(db, WAITERS.format("ingestion.canrover_application_work"), "1")
            until(db, ADAPTER, "3|disconnected")
            no_receipt(peer[0])
            release(gate)
            until(db, ADAPTER, "4|subscribed")
            confirm(Counter(), peer, boot)
            require(sql(db, COUNT) == "10", "exactly one additional winner after retry")


def changed_inventory(root, server, env, db):
    inventory = root / "inventory.json"
    frozen = inventory.read_bytes()
    # Block the first connection marker after preflight. Invalidate the
    # inventory before the unavailable broker can trigger an in-process retry.
    with process(PSQL, db) as gate:
        gate.stdin.write(b"BEGIN; LOCK ingestion.mqtt_subscriber_evidence IN SHARE MODE; SELECT 1;\n")
        expect_line(gate.stdout, b"1")
        with process(server, env, cwd=root) as live:
            until(db, WAITERS.format("ingestion.mqtt_subscriber_evidence"), "1")
            inventory.write_text("[]")
            release(gate)
            require(live.wait(timeout=10) == 1 and sql(db, ADAPTER) == "5|disconnected",
                    "changed inventory fences the running owner")
    failed = subprocess.run(server, env=env, capture_output=True, timeout=10)
    require(failed.returncode != 0 and b"configuration changed" in failed.stderr
            and sql(db, ADAPTER) == "5|disconnected", "inventory mutation before reconnect")
    inventory.write_bytes(frozen)


def exercise(root, host, url, reader):
    env = dict(PATH=os.environ["PATH"], JOINT_BIN=os.environ["JOINT_BIN"])
    db = database(url)
    profile = root / "profile.json"
    profile.write_text(json.dumps(dict(host=host, port=8883, transport="mtls", org="demo", did=DEVICE,
                                       max_payload=1400, provisioned_ms=1798100000000,
                                       catalogue="battery-a1-bus0")))

    def command(action):
        return [sys.executable, "-IB", HERE / "joint.py", action, profile]

    def report():
        return json.loads(subprocess.check_output(command("report"), env=env, timeout=15))

    subprocess.run(command("prepare"), env=dict(env, DATABASE_URL=url), check=True, timeout=90)
    require(report()["subscriber"] is None, "no connection while preparing")
    observed = Counter()
    server = command("serve")
    with subscriber(server, env, root):
        until(db, ADAPTER, "1|subscribed")
        require(subprocess.run(server, env=env, timeout=10).returncode == 1
                and sql(db, ADAPTER) == "1|subscribed", "exclusive checkpoint owner")
        with publisher(root, host, 4) as peer:
            normal(observed, db, peer)
            receive(reader, TLM, root / "effects.db")
        with publisher(root, host, 4) as peer:
            catch_up(observed, db, peer, report)

    with ExitStack() as running:
        with publisher(root, host, 4) as peer:
            publish(peer, "tlm/live", encode(QUEUED))
            no_receipt(peer[0])
            require(sql(db, COUNT) == "6", "no server acceptance on publisher PUBACK")
            running.enter_context(subscriber(server, env, root))
            resume(observed, db, peer)
        with publisher(root, host, 4) as peer:
            reboot(observed, db, peer)
        until(db, "SELECT count(*) FROM ingestion.canrover_publications WHERE ordinal < message_count", "0")

    result = report()
    expected = Counter({("t", 1, sq, "accepted"): 1 for sq in range(1, 8)})
    expected.update({("e", 412, 1129, "accepted"): 2, ("e", 413, 1130, "accepted"): 1,
                     ("t", 1, 6, "accepted"): 1, ("t", 1, 6, "quarantined"): 1})
    require(observed == expected, "twelve exact receipts, two repeats and none for QoS 0")
    require(result["untracked_winners"] == 0 and result["pending_outputs"] == 0
            and result["accepted_repeats"] == [
                dict(ring="e", boot=412, ring_sequence=1129, repeats=1),
                dict(ring="t", boot=1, ring_sequence=6, repeats=1),
                dict(ring="t", boot=1, ring_sequence=7, repeats=1)],
            "recovery, retry and QoS 0 winner counted separately from conflicts")
    # Timing writes can be cancelled by live work. Verify the exact rows
    # actually recorded independently from the device's wire witness.
    attempts = sql(db, """SELECT ring, boot, ring_sequence, count(*)
                          FROM ingestion.canrover_receipt_timings WHERE outcome = 'accepted'
                          GROUP BY ring, boot, ring_sequence HAVING count(*) > 1 ORDER BY 1, 2, 3""")
    repeated = "\n".join(f"{r['ring']}|{r['boot']}|{r['ring_sequence']}|{r['attempts']}"
                         for r in result["repeated_accepted_receipts"])
    require(result["advisory_receipts"] == int(sql(db, TIMINGS)) <= 12
            and result["advisory_recovery"] == int(sql(db, TIMINGS + " WHERE recovery")) <= 1
            and repeated == attempts and result["subscriber"]["state"] == "disconnected"
            and len(result["quarantine"]) == 1 and result["quarantine"][0]["reason"] == "conflict"
            and sum(item["records"] for item in result["accepted"]) == 9
            and result["accepted"][-1]["qos_zero_first"] == 1
            and sql(db, "SELECT count(*) FROM ingestion.canrover_normalisations") == "7",
            "one durable effect per original, separate conflict and exact advisory counts")
    retry(root, host, server, env, db)
    require(report()["accepted_repeats"] == result["accepted_repeats"], "rolled-back claim excluded")
    return server, env


def run():
    os.umask(0o077)
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        for name in ("compose.yaml", "mosquitto.conf"):
            shutil.copyfile(HERE / "joint" / name, root / name)
        with prepared_laboratory(root, DEVICE, consumer=True) as (host, compose):
            configure_output(root)
            audit(root)
            compose("up", "-d", "--wait", "broker")
            admission(root, host)
            with postgres() as url:
                with consumer(root, host) as reader:
                    server, env = exercise(root, host, url, reader)
                compose("stop", "broker")
                changed_inventory(root, server, env, database(url))
                # The keeper still owns this private address. The broker is
                # unavailable for the initial attempt and all five retries.
                failed = subprocess.run(server, env=env, timeout=90)
                require(failed.returncode == 3 and sql(database(url), ADAPTER) == "11|disconnected",
                        "bounded connection attempts and clean shutdown")
    print("QoS 0, conflict, reader, retry and report controls passed. Synthetic rehearsal only.")


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminate)
    run()
