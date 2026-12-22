"""Opt-in MQTT v1 recovery workload against disposable Mosquitto and PostgreSQL."""
from contextlib import closing, contextmanager, ExitStack
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ingest as lab


BUDGET_NS = 10_000_000_000
CONTROL = (32, 524288)


class ReceiptWindow:
    """Bound even fragmented reads and the return ACK to one PUBLISH deadline."""

    def __init__(self, client, start):
        self.client = client
        self.start = start

    def limit(self):
        remaining = self.start + BUDGET_NS - time.monotonic_ns()
        if remaining <= 0:
            raise TimeoutError("receipt deadline")
        self.client.settimeout(remaining / 1e9)

    def recv(self, size):
        self.limit()
        return self.client.recv(size)

    def sendall(self, data):
        self.limit()
        self.client.sendall(data)


class Spool:
    """One writer. Reopen SQLite on every operation, including after disconnect."""

    def __init__(self, disk):
        self.sent = {}
        self.wire = []
        self.phase = "setup"
        self.results = {}
        self.path = disk / "publisher.sqlite"
        with closing(sqlite3.connect(self.path)) as conn, conn:
            conn.execute("""CREATE TABLE events (
                n INTEGER PRIMARY KEY, payload BLOB UNIQUE, uplink TEXT, receipt TEXT,
                attempts INTEGER DEFAULT 0, pending INTEGER DEFAULT 1)""")
            for n in range(1, 7):
                payload = b"\1" + b"trial731" + n.to_bytes(8) + b"\4gw01" + n.to_bytes(4)
                conn.execute("INSERT INTO events(n,payload,uplink,receipt) VALUES(?,?,?,?)",
                             (n, payload, lab.UP, lab.RECEIPT))

    @contextmanager
    def report(self, queue):
        try:
            yield
        except (Exception, SystemExit) as error:
            self.results.update(failed_phase=self.phase, error=type(error).__name__)
            raise
        finally:
            outstanding = self.pending(sent_only=True)
            for number in outstanding:
                if number not in self.sent:
                    continue
                start, record = self.sent[number]
                if record["outcome"] == "unconfirmed":
                    elapsed = time.monotonic_ns() - start
                    record.update(waited_ns=elapsed)
                    if elapsed > BUDGET_NS:
                        record.update(outcome="timeout")
            print(json.dumps(dict(queue=queue, wire_attempts=self.wire,
                                  late_receipts=[a["event"] for a in self.wire
                                                 if a.get("elapsed_ns", 0) > BUDGET_NS],
                                  missed_budgets=[a["event"] for a in self.wire
                                                  if a["outcome"] == "timeout"
                                                  or a.get("elapsed_ns", 0) > BUDGET_NS],
                                  outstanding=outstanding,
                                  outstanding_ids=[message_id(self.payload(n)) for n in outstanding],
                                  **self.results)), flush=True)

    def pending(self, *, sent_only=False):
        with closing(sqlite3.connect(self.path)) as conn:
            return [n for n, in conn.execute(
                "SELECT n FROM events WHERE pending AND attempts>=? ORDER BY n", (int(sent_only),))]

    def publish(self, client, number):
        with closing(sqlite3.connect(self.path)) as conn, conn:
            payload, topic, attempt = conn.execute("""UPDATE events SET attempts=attempts+1
                WHERE n=? AND pending AND attempts<6 RETURNING payload,uplink,attempts""", (number,)).fetchone()
        record = dict(event=number, attempt=attempt, outcome="unconfirmed")
        self.wire.append(record)
        self.sent[number] = time.monotonic_ns(), record
        lab.publish(client, number + 1, {"payload": payload.hex()}, topic)

    def send(self, client, number):
        self.publish(client, number)
        lab.puback(client, number + 1)

    def lost_copy(self, number, reason):
        start, record = self.sent[number]
        record.update(outcome=reason, observed_ns=time.monotonic_ns() - start)

    def payload(self, number):
        with closing(sqlite3.connect(self.path)) as conn:
            return conn.execute("SELECT payload FROM events WHERE n=?", (number,)).fetchone()[0]

    def exchange(self, client, number, drop=False):
        self.publish(client, number)
        self.confirm(client, number, drop, await_puback=True)

    def confirm(self, client, number, drop=False, *, await_puback=False):
        with closing(sqlite3.connect(self.path)) as conn, conn:
            payload, topic = conn.execute("SELECT payload,receipt FROM events WHERE pending AND n=?",
                                          (number,)).fetchone()
            lab.require(topic == lab.RECEIPT, "receipt binding")
            expected = b"\1\1" + payload[1:17] + hashlib.sha256(payload).digest()
            start, record = self.sent[number]
            timeout = client.gettimeout()
            try:
                window = ReceiptWindow(client, start)
                packet = lab.read(window) if await_puback else None
                if packet and packet[0] == 0x40:
                    lab.puback(window, number + 1, packet=packet)
                    await_puback = False
                    packet = None
                lab.receipt(window, {"matching_receipt": expected.hex()}, packet=packet)
                elapsed = time.monotonic_ns() - start
            except TimeoutError:
                record.update(outcome="timeout", waited_ns=time.monotonic_ns() - start)
                raise
            finally:
                client.settimeout(timeout)
            record.update(outcome="discarded" if drop else "matched", elapsed_ns=elapsed)
            if elapsed > BUDGET_NS:
                raise TimeoutError("late receipt")
            if not drop:
                conn.execute("UPDATE events SET pending=0 WHERE n=?", (number,))
        if await_puback:
            lab.puback(client, number + 1)


@contextmanager
def subscriber(command, env):
    with lab.process(command, env) as live:
        lab.expect_line(live.stderr, b"MQTT subscription ready")
        yield live
        lab.stop(live)


def message_id(payload):
    scope = b"fleetiq/mqtt/event/v1\0\0\0\0\x08tenant-a\0\0\0\x08asset-01"
    return "mqtt.v1." + hashlib.sha256(scope + payload[1:17]).hexdigest()


def history(db, spool, numbers):
    # Compare complete sets, including extra rows that an inner join would hide.
    frames = lab.sql(db, """SELECT message_id, encode(payload,'hex'), received_at_ms
                           FROM ingestion.accepted_messages ORDER BY message_id""")
    expected = {}
    with closing(sqlite3.connect(spool.path)) as conn:
        for n in numbers:
            payload, = conn.execute("SELECT payload FROM events WHERE n=?", (n,)).fetchone()
            key = payload[1:17]
            identity = message_id(payload)
            expected[identity] = (payload.hex(), key.hex())
    rows = [line.split("|") for line in frames.splitlines()]
    lab.require([(i, p) for i, p, _ in rows] == sorted((i, p) for i, (p, _) in expected.items()),
                "accepted identity or frame mismatch")
    origins = lab.sql(db, """SELECT message_id, encode(event_key,'hex'), uplink
                            FROM ingestion.mqtt_origins ORDER BY message_id""")
    lab.require(origins.splitlines() == sorted(f"{i}|{k}|{lab.UP}" for i, (_, k) in expected.items()),
                "origin mismatch")
    work = lab.sql(db, """SELECT message_id, session_id, sequence, status, generation
                         FROM ingestion.replay_work ORDER BY message_id""")
    lab.require(work.splitlines() == sorted(f"{i}|{i}|1|pending|0" for i in expected), "replay mismatch")
    return {i: t for i, _, t in rows}


def expire(directory, host, command, env, spool):
    # Authorized fault injector resumes the stopped adapter's session and
    # expires it on DISCONNECT, leaving its real checkpoint untouched.
    with lab.publisher(directory, host) as client:
        spool.send(client, 6)
        with lab.connection(directory, host, "probe") as probe:
            lab.send(probe, 0x10, lab.field("MQTT") + bytes.fromhex("05 00 003c 08 21 0001 11 00000e10")
                     + lab.field("probe"))
            header, ack = lab.read(probe)
            lab.require(header == 0x20 and ack[:2] == b"\1\0", "broker did not resume")
            header, body = lab.read(probe)
            lab.require(header == 0x32 and body.startswith(lab.field(lab.UP))
                        and body.endswith(spool.payload(6)), "missing unacknowledged copy")
            lab.send(probe, 0xe0, bytes.fromhex("00 05 11 00000000"))
            lab.require(not probe.recv(1), "expiry disconnect")
        with lab.process(command, env) as live:
            lab.expect_line(live.stderr, b"MQTT Session")
            lab.require(live.wait(timeout=10) == 1, "session loss not isolated")
        lab.no_receipt(client)
        lab.require(spool.pending() == [6], "lost outstanding event")
    # Simulate supervised reconciliation. Archive the synthetic checkpoint
    # only after the broker discarded its session and the adapter stopped.
    print("Session expiry isolated. Reset both sides under the drill operator.")
    # Even the failed reconnect may leave a new session at the broker.
    with lab.connection(directory, host, "probe") as probe:
        lab.send(probe, 0x10, lab.field("MQTT") + bytes.fromhex("05 02 003c 03 21 0001") + lab.field("probe"))
        header, ack = lab.read(probe)
        lab.require(header == 0x20 and ack[:2] == bytes(2), "clean session reset")
        lab.send(probe, 0xe0, b"")
        lab.require(not probe.recv(1), "reset disconnect")
    (directory / "session").rename(directory / "quarantined")
    (directory / "session").mkdir(mode=0o700)


def replay(db, url, binaries, spool, client):
    expected = []
    for n in range(1, 7):
        payload = spool.payload(n)
        expected.append(f"{message_id(payload)}|gateway|count|integer|{n}|good")
    start = time.monotonic()
    with lab.process([binaries / "fleetiq-server", "replay-worker"], {"DATABASE_URL": url}) as worker:
        lab.until(db, """SELECT count(*) FROM ingestion.replay_work
                         WHERE status='completed' AND generation=1""", "6", timeout=60)
        elapsed = time.monotonic() - start
        lab.stop(worker)
    rows = lab.sql(db, """SELECT message_id, endpoint_id, signal_id, value_kind, value_integer, quality
                         FROM ingestion.decoded_observations ORDER BY message_id""")
    lab.require(rows.splitlines() == sorted(expected), "missing or duplicate decoded effect")
    lab.no_receipt(client)
    return round(elapsed * 1000)


def pressure(directory, binaries, queue, spool):
    # Report while the spool and both disposable services still exist.
    with ExitStack() as fixtures, spool.report(queue):
        artifact = lab.component(directory, binaries)
        db, url = fixtures.enter_context(lab.database(binaries, artifact))
        host, compose = fixtures.enter_context(lab.broker(directory, queue))
        config = lab.configure(directory, host, hashlib.sha256(artifact).hexdigest())
        command = [binaries / "fleetiq-server", "ingest-mqtt"]
        env = dict(DATABASE_URL=url, FLEETIQ_MQTT_CONFIG=config)
        with subscriber(command, env):
            pass
        spool.phase = "offline publish"
        with lab.publisher(directory, host) as client:
            for number in range(1, 5):
                spool.send(client, number)
            lab.no_receipt(client)
        lab.require(spool.pending() == list(range(1, 7)), "PUBACK cleared spool")
        spool.phase = "broker restart"
        compose("stop", "broker")
        data = compose("exec", "-T", "keeper", "stat", "-c", "%s", "/mosquitto/data/mosquitto.db")
        lab.require(int(data) > 0, "empty broker snapshot")
        compose("up", "-d", "--wait", "broker")
        spool.phase = "restored receipts"
        control = queue == CONTROL
        survivors = [1, 2, 3, 4] if control else [1, 2]
        with lab.publisher(directory, host) as client, subscriber(command, env):
            for number in survivors:
                spool.confirm(client, number)
            # A fresh exchange is a FIFO barrier behind all restored copies.
            spool.phase = "barrier"
            spool.exchange(client, 5, drop=not control)
            expected = [6] if control else [3, 4, 5, 6]
            lab.require(spool.pending() == expected, "unexpected queue survivors")
            before = history(db, spool, [*survivors, 5])
        spool.results.update(snapshot_bytes=int(data), restored=survivors,
                             queue_losses=[] if control else [3, 4])
        if control:
            spool.results.update(accepted=sorted(before))
            return
        for number in (3, 4):
            spool.lost_copy(number, "queue loss")
        print("Restored 1,2. Lost 3,4. Dropped receipt 5.")
        spool.phase = "reconciliation"
        start = time.monotonic()
        with lab.publisher(directory, host) as client, subscriber(command, env) as live:
            for number in spool.pending(sent_only=True):
                spool.exchange(client, number)
            drain = time.monotonic() - start
            after = history(db, spool, range(1, 6))
            lab.require(before.items() <= after.items(), "changed first receipt")
            status = Path(f"/proc/{live.pid}/status").read_text()
            peak = int(next(line.split()[1] for line in status.splitlines() if line.startswith("VmHWM:")))
        print("Recovered dropped copies and unchanged winner.")
        spool.phase = "session expiry"
        expire(directory, host, command, env, spool)
        spool.lost_copy(6, "expired")
        spool.phase = "session recovery"
        lab.require(history(db, spool, range(1, 6)) == after, "expired copy changed history")
        with lab.publisher(directory, host) as client, lab.process(command, env) as live:
            lab.expect_line(live.stderr, b"MQTT subscription ready")
            spool.exchange(client, 6)
            accepted = history(db, spool, range(1, 7))
            lab.require(after.items() <= accepted.items() and not spool.pending(), "failed reconciliation")
            spool.phase = "poison"
            lab.publish(client, 8, {"payload": spool.payload(6)[:-1].hex()})
            lab.puback(client, 8)
            lab.expect_line(live.stderr, b"MQTT Rejected")
            lab.require(live.wait(timeout=10) == 1, "poison not isolated")
            lab.no_receipt(client)
            lab.require(history(db, spool, range(1, 7)) == accepted, "poison changed history")
            spool.phase = "replay"
            replay_ms = replay(db, url, binaries, spool, client)
        with closing(sqlite3.connect(spool.path)) as conn:
            attempts = dict(conn.execute("SELECT n, attempts FROM events ORDER BY n"))
        lab.require(attempts == {1: 1, 2: 1, 3: 2, 4: 2, 5: 2, 6: 2}, "incorrect retry ledger")
        duplicates = lab.sql(db, "SELECT count(*) - count(DISTINCT message_id) FROM ingestion.accepted_messages")
        spool.results.update(spool_bytes=spool.path.stat().st_size, adapter_peak_kib=peak,
                             reconcile_ms=round(drain * 1000), accepted=sorted(accepted),
                             attempts=attempts, replay_ms=replay_ms, lost=spool.pending(),
                             duplicates=int(duplicates))


if __name__ == "__main__":
    lab.require(len(sys.argv) == 2 and os.getuid() and os.environ.get("FLEETIQ_DEPLOY")
                and os.environ.get("DATABASE_URL"), "expected local drill environment and binary directory")
    os.umask(0o077)
    try:
        for limits in (CONTROL, (2, 524288), (32, 52)):
            with (tempfile.TemporaryDirectory(dir="/dev/shm") as directory,
                  tempfile.TemporaryDirectory(dir="target") as disk):
                pressure(Path(directory), Path(sys.argv[1]).resolve(strict=True), limits, Spool(Path(disk)))
    except (OSError, ValueError, sqlite3.Error, subprocess.SubprocessError) as error:
        raise SystemExit(f"MQTT recovery incomplete ({type(error).__name__})") from None
    print("Synthetic MQTT queue, recovery, expiry, poison and cleanup passed")
