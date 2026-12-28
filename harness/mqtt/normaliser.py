from contextlib import contextmanager
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import signal
import sqlite3
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from boot import COUNTS, inventory, subscriber, terminate
from canrover import cbor, publication, receipt, typed_record
from fms import ACK, DEVICE, INPUTS, admission, configure, publish, publisher
from ingest import (component, connection, database, field, laboratory, no_receipt, process,
                    read, receipt_number, require, send, sql, until)
from state import ADAPTER
from sequences import CHECKS, heartbeat
from ingest import PSQL, expect_line

TOPICS = [f"fms/v1/demo/norm/{DEVICE}/{kind}" for kind in ("tlm", "alm", "evt")]
BASE = 1798106400000
RECORD = dict(pv=[1, 0], mt="tlm", b=1, sq=1, tp=BASE + 20, t0=BASE, tq=dict(src="gnss", age=1),
              pos=dict(fix=0, private=b"ignore"), p=[dict(bus=0, src="a1", f=[
                  [769, 0, "13F8FE57A2", 1], [1028, 2, "04", 1], [1281, 3, "", 1], [1281, 4, "", 1, 1]])])
TLM = dict(pv=[1, 0], mt="tlm", b=1, sq=1, rev=1, t0=BASE, tq=dict(src="gnss", age=1),
           pos=dict(fix=0), p=[dict(src="a1", cat="778f39368af46d84",
                                    s=[[0, 0, 81], [1, 0, 51.12], [2, 0, -42.5], [10, 2, 4]])])
ALARM = dict(pv=[1, 0], mt="alm", aid=1, k="battery.fault", st="active", by="equip", t=BASE + 2,
             tq=dict(src="gnss", age=1), src="a1", sev=3, v=4)
PROGRESS = """SELECT ordinal, message_count FROM ingestion.canrover_publications
              WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01' ORDER BY publication_id"""


def rights(kind):
    return [dict(acltype=kind, topic=topic, allow=True) for topic in TOPICS]


def configure_output(lab):
    configure(lab)
    path = lab / "acl"
    policy = json.loads(path.read_text())
    policy["roles"][1]["acls"].extend(rights("publishClientSend"))
    policy["roles"].append(dict(rolename="reader", acls=rights("subscribeLiteral") + rights("publishClientReceive")))
    policy["clients"].append(dict(username="reader", clientid="reader", roles=[dict(rolename="reader")]))
    path.write_text(json.dumps(policy))


def audit(lab):
    policy = json.loads((lab / "acl").read_text())
    require(policy["clients"].pop() == dict(username="reader", clientid="reader", roles=[dict(rolename="reader")])
            and policy["roles"].pop() == dict(rolename="reader", acls=rights("subscribeLiteral")
                                                + rights("publishClientReceive")), "read-only FMS identity")
    role = policy["roles"][1]
    require(role["rolename"] == "probe", "normaliser owner")
    outputs = role["acls"][-3:]
    require(outputs == rights("publishClientSend"), "normaliser grants")
    del role["acls"][-3:]
    grants = inventory(policy) + [(role["rolename"], "publish", item["topic"]) for item in outputs]
    (lab / "inventory.json").write_text(json.dumps(grants))


@contextmanager
def consumer(lab, host, resumed=False):
    with connection(lab, host, "reader") as reader:
        send(reader, 0x10, field("MQTT") + bytes.fromhex("05 00 003c 05 11 00015180") + field("reader"))
        header, body = read(reader)
        require(header == 0x20 and body[:2] == bytes([resumed, 0]), "FMS CONNACK")
        for topic in [*TOPICS, INPUTS[2], INPUTS[4], ACK, "fms/v1/demo/norm/OTHER/tlm"]:
            send(reader, 0x82, b"\0\1\0" + field(topic) + b"\x09")
            allowed = b"\1" if topic in TOPICS else b"\x87"
            require(read(reader) == (0x90, b"\0\1\0" + allowed), "FMS exact grants")
        no_receipt(reader)
        yield reader
        send(reader, 0xe0, b"")


def receive(reader, expected, store, *, duplicate=False):
    def exact(n):
        data = bytearray()
        while len(data) < n:
            block = reader.recv(n - len(data))
            require(block, "FMS socket closed")
            data.extend(block)
        return bytes(data)

    flags, size = exact(2)
    if size >= 128:
        size = size % 128 + 128 * exact(1)[0]
    require(flags == 0x32 and size <= 16489, "QoS 1 without retention")
    name = field(f"fms/v1/demo/norm/{DEVICE}/" + expected["mt"])
    body = exact(size)
    number = body[len(name):len(name) + 2]
    require(number != b"\0\0" and body.startswith(name + number + b"\0"), "ordered FMS topic")
    payload = body[len(name) + 3:]
    tag = payload.index(b"btp\x1b") + 4
    tp = int.from_bytes(payload[tag:tag + 8])
    require(1577836800000 <= tp <= 4102444800000 and cbor(dict(expected, tp=tp)) == payload,
            "exact FMS CBOR and publication clock")
    # Exact canonical bytes above establish the complete typed record, including
    # every identity field. FMS §7.2 excludes tp and MQTT packet identifiers.
    mt = expected["mt"]
    if mt == "tlm":
        key = (DEVICE, mt, expected["b"], expected["sq"])
    elif mt == "alm":
        key = (DEVICE, mt, expected["aid"], expected["st"])
    else:
        d = expected["d"]
        key = (DEVICE, mt, expected["k"], expected["src"], expected["t"], d.get("bus", d.get("ring")))
    with sqlite3.connect(store) as db:
        db.execute("""CREATE TABLE IF NOT EXISTS effects (
                       identity TEXT PRIMARY KEY, rev INTEGER, body BLOB)""")
        changed = db.execute("""INSERT INTO effects VALUES (?, ?, ?)
            ON CONFLICT(identity) DO UPDATE SET rev = excluded.rev, body = excluded.body
            WHERE excluded.rev > effects.rev OR (? = 'alm' AND excluded.body <> effects.body)""",
            (json.dumps(key), expected.get("rev", 0), cbor(expected), mt))
        require(changed.rowcount == int(not duplicate), "one logical FMS effect")
    send(reader, 0x40, number)


WAITING = """SELECT count(*) FROM pg_locks WHERE NOT granted AND locktype = 'advisory'
             AND database = (SELECT oid FROM pg_database WHERE datname = current_database())
             AND objid = {}"""
PENDING = "0|3\n0|1"


def blocked_by(db, waiter, blocker, event):
    until(db, f"""SELECT count(*) FROM pg_stat_activity w
                  JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid))
                  WHERE w.datname = current_database() AND b.datname = w.datname
                    AND w.application_name = '{waiter}' AND b.application_name = '{blocker}'
                    AND w.wait_event = '{event}'""", "1")


def release(gate):
    gate.stdin.write(b"COMMIT; SELECT 1;\n")
    expect_line(gate.stdout, b"1")


@contextmanager
def barrier(db, key):
    with process(PSQL, db) as gate:
        gate.stdin.write(f"BEGIN; SELECT pg_advisory_xact_lock({key}) IS NOT NULL;\n".encode())
        expect_line(gate.stdout, b"t")
        yield gate


@contextmanager
def crash_after_publish(command, url, lab, db, key):
    with barrier(db, key), process(command, {"DATABASE_URL": url}, cwd=lab) as live:
        yield
        until(db, WAITING.format(key), "1")
        live.kill()
        require(live.wait(timeout=10) == -signal.SIGKILL, "publisher crash")
        # A PostgreSQL backend can outlive its client. Keep the barrier
        # through the original lock timeout so completion cannot commit.
        until(db, WAITING.format(key), "0")


def replace_owner(command, url, lab, db, reader, store):
    with (process(PSQL, dict(db, PGAPPNAME="gate")) as gate,
          process(PSQL, dict(db, PGAPPNAME="replacement")) as replacement):
        gate.stdin.write(b"BEGIN; LOCK ingestion.canrover_publications IN ACCESS EXCLUSIVE MODE; SELECT 1;\n")
        expect_line(gate.stdout, b"1")
        with process(command, {"DATABASE_URL": url + "?application_name=sender"}, cwd=lab) as live:
            until(db, ADAPTER, "4|subscribed")
            blocked_by(db, "sender", "gate", "relation")
            until(db, """SELECT count(*) FROM pg_locks WHERE NOT granted AND mode='AccessShareLock'
                         AND relation='ingestion.canrover_publications'::regclass""", "1")
            replacement.stdin.write(b"""BEGIN; UPDATE ingestion.mqtt_subscriber_evidence
                SET generation = generation + 1, state = 'connecting'
                WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01' RETURNING generation;
""")
            blocked_by(db, "replacement", "sender", "transactionid")
            release(gate)
            expect_line(replacement.stdout, b"5")
            receive(reader, TLM, store, duplicate=True)
            blocked_by(db, "sender", "replacement", "transactionid")
            release(replacement)
            require(live.wait(timeout=10) == 1, "stale sender refused")
    require(sql(db, PROGRESS) == PENDING and sql(db, ADAPTER) == "5|connecting",
            "stale owner cannot advance or disconnect its replacement")


def ingress(command, url, lab, db, peer, version):
    wire = cbor(typed_record(RECORD))
    identity, stable = publication(RECORD, wire)
    expected = receipt([[*identity, "accepted", sha256(stable).digest()[:16]]])
    with subscriber(command, {"DATABASE_URL": url}, lab):
        until(db, ADAPTER, "1|subscribed")
        for up, oldest in enumerate((1129, 1129, 1132, 1132), 1):
            heartbeat(peer, up, oldest)
            until(db, CHECKS, str(up - 1))
            publish(peer, "tlm/live", wire, qos=int(up == 1))
            if up == 1:
                number = receipt_number(read(peer[0]), version, ACK, expected)
                send(peer[0], 0x40, number)
                require(sql(db, PROGRESS) == "0|3", "device receipt cannot acknowledge outbox")
            no_receipt(peer[0])
        require(sql(db, ADAPTER) == "1|subscribed", "one connection for heartbeat progress")
        require(sql(db, PROGRESS) == PENDING, "reader outage leaves both cursors pending")
    at = int(sql(db, "SELECT received_at_ms FROM ingestion.accepted_messages"))
    event = dict(pv=[1, 0], mt="evt", k="data.unknown_id", sev=1, src="a1", t=at,
                 tq=dict(src="est", lo=at, hi=at), d=dict(bus=0, ids=[1281, 1281], extended=[False, True]))
    at = int(sql(db, """SELECT received_at_ms FROM ingestion.canrover_loss_events
                        JOIN ingestion.canrover_snapshots USING (tenant_id, evidence_id)"""))
    lost = dict(pv=[1, 0], mt="evt", k="data.lost", sev=2, src="dev", t=at,
                tq=dict(src="est", lo=at, hi=at), d=dict(ring="e", sq=[[1129, 1131]]))
    return event, lost


def exercise(lab, workers, host, binaries, db, url, version, level, compose):
    for source in (binaries / "examples/boot_subscriber", binaries / "fleetiq-protocol-live"):
        shutil.copy(source, workers / source.name)
    (lab / "session").mkdir()
    command = [workers / "boot_subscriber", host, "--normaliser"]
    store = workers / "consumer.db"
    sql(db, """CREATE FUNCTION block_progress() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN
                   PERFORM pg_advisory_xact_lock(CASE WHEN OLD.ring IS NULL THEN 767 + OLD.ordinal ELSE 770 END);
                   RETURN NEW;
               END;
               $$;
               CREATE TRIGGER block_progress BEFORE UPDATE ON ingestion.canrover_publications
                   FOR EACH ROW EXECUTE FUNCTION block_progress();""")
    audit(lab)
    with publisher(lab, host, level) as peer:
        event, lost = ingress(command, url, lab, db, peer, version)
        with consumer(lab, host) as reader, crash_after_publish(command, url, lab, db, 767):
            receive(reader, TLM, store)
        no_receipt(peer[0])
        require(sql(db, PROGRESS) == PENDING, "no progress after publisher crash")
    compose("stop", "broker")
    with process(command, {"DATABASE_URL": url}, cwd=lab) as live:
        require(live.wait(timeout=10) == 3 and sql(db, PROGRESS) == PENDING, "broker loss")
    compose("up", "-d", "--wait", "broker")
    audit(lab)
    with consumer(lab, host, resumed=True) as reader, publisher(lab, host, level) as peer:
        replace_owner(command, url, lab, db, reader, store)
        no_receipt(peer[0])
        with (barrier(db, 767) as first, barrier(db, 768) as second, barrier(db, 769) as third,
              crash_after_publish(command, url, lab, db, 770)):
            for ordinal, (expected, gate) in enumerate(((TLM, first), (ALARM, second), (event, third))):
                receive(reader, expected, store, duplicate=ordinal == 0)
                until(db, WAITING.format(767 + ordinal), "1")
                require(sql(db, PROGRESS) == f"{ordinal}|3\n0|1", "only the head may advance")
                release(gate)
                until(db, PROGRESS, f"{ordinal + 1}|3\n0|1")
                no_receipt(peer[0])
            receive(reader, lost, store)
        require(sql(db, PROGRESS) == "3|3\n0|1", "loss remains pending after crash")
        with subscriber(command, {"DATABASE_URL": url}, lab):
            receive(reader, lost, store, duplicate=True)
            until(db, PROGRESS, "3|3\n1|1")
        require(sql(db, PROGRESS) == "3|3\n1|1", "one acknowledgement per message")
        require(sql(db, COUNTS) == "1|1|0|0", "no additional application effects")
        with sqlite3.connect(store) as results:
            require(results.execute("SELECT COUNT(*) FROM effects").fetchone() == (4,), "four distinct results")
        no_receipt(peer[0])
        no_receipt(reader)


def main():
    require(len(sys.argv) == 2 and os.getuid() and os.environ.get("FLEETIQ_DEPLOY")
            and os.environ.get("DATABASE_URL"), "check private normaliser prerequisites")
    binaries = Path(sys.argv[1]).resolve(strict=True)
    os.umask(0o077)
    for version, level in (("3.1.1", 4), ("5.0", 5)):
        with (tempfile.TemporaryDirectory(dir="/dev/shm", prefix="fms-") as directory,
              tempfile.TemporaryDirectory(prefix="fms-worker-") as workers):
            lab = Path(directory)
            artifact = component(lab, binaries, canrover=True, guest_dir="target/telemetry-guest")
            (lab / "digest").write_bytes(sha256(artifact).digest())
            with (database(binaries, artifact, canrover=True) as (db, url),
                  laboratory(lab, DEVICE, localhost=True, consumer=True) as (host, compose)):
                configure_output(lab)
                compose("up", "-d", "--wait", "broker")
                admission(lab, host)
                exercise(lab, Path(workers), host, binaries, db, url, version, level, compose)
        print(version, "normaliser output and cleanup passed")


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminate)
    try:
        main()
    except (ValueError, OSError) as error:
        raise SystemExit(f"Normaliser drill incomplete ({type(error).__name__})") from None
