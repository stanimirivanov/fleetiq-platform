"""Accelerated plaintext J1-J4 with an internal-only broker. Accept no external settings."""
from collections import Counter
from copy import deepcopy
from contextlib import contextmanager
from hashlib import sha256
import json
import os
from pathlib import Path
import secrets
import signal
import socket
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from bench import J3_START, START
from boot import BOOT, EVENT, check_receipt, terminate
from canrover import STORED, cbor, publication, recovery
from fms import ACK, DEVICE, INPUTS, publish
from ingest import (PSQL, WAITERS, expect_line, field, no_receipt, prepared_laboratory,
                    process, puback, read, receipt_number, require, send, sql, stop, until)
from joint import database
from joint_drill import BOOT_EVENT, confirm, encode, postgres
from normaliser import release
from state import SAMPLES

PROFILE = dict(port=1883, transport="plaintext", org="demo", did=DEVICE,
               catalogue="es3000-enersys-v1", max_payload=1400)

META = dict(pv=[1, 0], mt="meta", b=1, did=DEVICE, enc="cbor", caps=["tlm", "evt"],
            dev=dict(type="test", fw="bench", hw=dict(model="lab", hwid="synthetic")),
            lim=dict(maxp=1400, inflight=4), src=[
                dict(kind=kind, slot=slot, bus=bus, list=dict(name=name, ver=1, crc=crc,
                                                             origin="changed", hash="00000000"))
                for bus, slot, kind, name, crc in [(0, "a1", "locomotive", "es3000-loco", "8b96bd0c"),
                                                  (1, "a2", "battery", "enersys-battery", "dea2a3f8")]])
RECORD = dict(pv=[1, 0], mt="tlm", b=1, sq=1, m0=840, tq=dict(src="none"), p=[
    dict(src="a1", bus=0, f=[[0x1a7, 17, "0001020304050607", 12]]),
    dict(src="a2", bus=1, f=[[0x3aa, 0, "70717273747576", 13], [0x72a, 51, "ff", 1]])])
COUNT = "SELECT count(*) FROM bench.records"


@contextmanager
def device(host, *, port=1883, password=None):
    with socket.create_connection((host, port), timeout=10) as client:
        auth = field(DEVICE) + field(password) if password else b""
        flags = 0xc2 if password else 0x02
        send(client, 0x10, field("MQTT") + bytes([4, flags, 0, 60]) + field(DEVICE) + auth)
        require(read(client) == (0x20, b"\0\0"), "device connected")
        send(client, 0x82, b"\0\1" + field(ACK) + b"\1")
        require(read(client) == (0x90, b"\0\1\1"), "device ack subscription")
        yield (client, b"")
        send(client, 0xe0, b"")


def check_custody(peer, report):
    observed = Counter()
    _, boot, sq = STORED["identity"]
    contested = dict(RECORD, b=boot, sq=sq)
    key, stable = publication(contested, encode(contested))
    for suffix, payload in (("tlm/live", encode(contested)), ("recover", recovery(key, stable))):
        publish(peer, suffix, payload)
        confirm(observed, peer, contested, "quarantined")
    publish(peer, "recover", bytes.fromhex(STORED["recovery"]["recovery_cbor_hex"]))
    number = receipt_number(read(peer[0]), "3.1.1", ACK,
                            bytes.fromhex(STORED["receipt"]["receipt_cbor_hex"]))
    send(peer[0], 0x40, number)

    # An opaque stored form can have the same bytes as an accepted record.
    key, stable = publication(RECORD, encode(RECORD))
    publish(peer, "recover", recovery(key, stable, stored=True))
    confirm(observed, peer, RECORD, "quarantined")
    publish(peer, "tlm/live", encode(RECORD))
    confirm(observed, peer, RECORD)
    result = report()
    require(all(row["boot"] != boot for row in result["accepted"]), "quarantine cannot become acceptance")
    require([row for row in result["exceptions"] if row["boot"] == boot] == [
        dict(disposition=name, ring="t", boot=boot, sq=sq, arrivals=count)
        for name, count in (("conflict", 2), ("repeat", 1), ("stored", 1))
    ], "first stored outcome and both conflicting copies")
    require(dict(disposition="conflict", ring="t", boot=1, sq=1, arrivals=1) in result["exceptions"],
            "stored form conflicts even with identical bytes")


def prepare(root, host, url, *, adapted_port=None):
    env = dict(PATH=os.environ["PATH"], BENCH_BIN=os.environ["BENCH_BIN"])
    db = database(url)
    profile = root / "bench.json"
    plan = dict(PROFILE, host=host)
    if adapted_port is not None:
        plan.update(mode="adapted-j3", port=adapted_port)
    profile.write_text(json.dumps(plan))

    def command(action, *args):
        return [sys.executable, "-IB", HERE / "bench.py", action, profile, *args]

    def report():
        return json.loads(subprocess.check_output(command("report"), env=env, timeout=15))

    server = command("serve", *(START if adapted_port is None else J3_START))
    subprocess.run(command("prepare"), env=dict(env, DATABASE_URL=url), check=True, timeout=30)
    require(report()["connections"] == 0, "preparation stays offline")
    return db, env, server, report


def check_history(root, host, url):
    db, env, server, report = prepare(root, host, url)
    observed = Counter()
    with process(server, env) as live, device(host) as peer:
        expect_line(live.stdout, b"subscribed")
        publish(peer, "meta", cbor(META), retained=True)
        until(db, "SELECT count(*) FROM bench.snapshots WHERE kind='meta'", "1")
        for boot, order in ((1, (2, 3)), (2, (3, 2))):
            for sq in (2, 3, 4):
                publish(peer, "tlm/live", encode(dict(RECORD, b=boot, sq=sq)), qos=0)
                until(db, COUNT, str(3 * (boot - 1) + sq - 1))
            for sq in (*order, *reversed(order)):
                packet = dict(RECORD, b=boot, sq=sq, h=True)
                publish(peer, "tlm/hist", encode(packet))
                confirm(observed, peer, packet)
        changed = dict(RECORD, b=2, sq=4, h=True, m0=841)
        publish(peer, "tlm/hist", encode(changed))
        confirm(observed, peer, changed, "quarantined")
        until(db, "SELECT count(*) FROM bench.receipts", "9")
        result = report()
        reversal = [dict(ring="t", boot=2, previous=3, sq=2)]
        missing = [dict(ring="t", boot=b, sq=4) for b in (1, 2)]
        require(not result["order_reversals"] and not result["missing_receipt_pubacks"],
                "live winners remain ordered and all actual receipts were confirmed")
        require(result.get("qos1_order_reversals") == reversal
                and result.get("history_order_reversals") == reversal,
                "measure first matching history order independently of live copies and retries")
        require(result["awaiting_qos1"] == result["awaiting_history"] == missing,
                "conflicts cannot satisfy a live winner awaiting history")
        packet = dict(RECORD, b=1, sq=4)
        key, raw = publication(packet, encode(packet))
        publish(peer, "recover", recovery(key, raw))
        confirm(observed, peer, packet)
        result = report()
        require(result["awaiting_qos1"] == missing[1:] and result["awaiting_history"] == missing,
                "recovery is not proof of history delivery")
        with process(PSQL, db) as gate:
            gate.stdin.write(b"BEGIN; LOCK bench.records IN SHARE MODE; SELECT 1;\n")
            expect_line(gate.stdout, b"1")
            publish(peer, "tlm/live", encode(dict(RECORD, sq=5)))
            until(db, WAITERS.format("bench.records"), "1")
            (root / "bench.json").write_text(json.dumps(dict(PROFILE, host=host, org="other")))
            release(gate)
            require(live.wait(timeout=8) == 1 and sql(db, COUNT) == "6"
                    and sql(db, "SELECT count(*) FROM bench.winners") == "6",
                    "profile change while waiting must roll back both claim and record")
            no_receipt(peer[0])

    # Resume the same synthetic assignment with a permanent write refusal.
    (root / "bench.json").write_text(json.dumps(dict(PROFILE, host=host)))
    sql(db, "REVOKE INSERT ON bench.records FROM " + db["PGDATABASE"])
    with process(server, env) as live:
        expect_line(live.stdout, b"subscribed")
        require(live.wait(timeout=8) == 1 and b"Configuration" in live.stderr.read(256)
                and report()["connections"] == 2, "permanent write refusal must not retry MQTT")


def check_epochs(root, host, url):
    db, env, server, report = prepare(root, host, url)
    observed = Counter()
    with process(server, env) as live, device(host) as peer:
        expect_line(live.stdout, b"subscribed")
        publish(peer, "meta", cbor(META), retained=True)
        until(db, "SELECT count(*) FROM bench.snapshots WHERE kind='meta'", "1")
        for boot, sq in ((2, 43), (1, 42), (3, 0)):
            packet = dict(RECORD, b=boot, sq=sq, h=True)
            publish(peer, "tlm/hist", encode(packet))
            confirm(observed, peer, packet)
        crossed = dict(ring="t", boot=1, previous=43, sq=42)
        unproven = dict(ring="t", boot=3, previous=42, sq=0)
        before = report()
        require(before["qos1_order_reversals"] == before["history_order_reversals"]
                == [crossed, unproven], "a reboot or zero alone cannot reset the sequence")

        # A late reset belongs to its creating boot. Only its named ring restarts.
        first = dict(BOOT_EVENT, b=2, sq=20)
        reset = dict(pv=[1, 0], mt="evt", b=3, sq=19, k="queue.reset", src="dev",
                     sev=2, tq=dict(src="none"), m=1, d=dict(ring="t", why="lost"))
        for event in (first, reset, reset, dict(reset, b=4, sq=0, d=dict(ring="e", why="lost"))):
            publish(peer, "evt", encode(event))
            confirm(observed, peer, event)
        after = report()
        require(after["history_order_reversals"] == [crossed]
                and after["qos1_order_reversals"] == [
                    dict(ring="e", boot=3, previous=20, sq=19), crossed],
                "each accepted reset starts one epoch only for its affected ring")
        stop(live)


def exercise(root, host, url):
    db, env, server, report = prepare(root, host, url)
    profile = root / "bench.json"
    frozen = profile.read_text()
    profile.write_text(json.dumps(dict(PROFILE, host=host, did="OTHER")))
    require(subprocess.run(server, env=env, timeout=10, capture_output=True).returncode != 0,
            "assignment mutation")
    profile.write_text(frozen)
    observed = Counter()
    with process(server, env) as live:
        expect_line(live.stdout, b"subscribed")
        require(subprocess.run(server, env=env, timeout=10, capture_output=True).returncode != 0,
                "exclusive owner")
        with device(host) as peer:
            publish(peer, "meta", cbor(META), retained=True)
            publish(peer, "status", cbor(SAMPLES["birth"]["display"]), retained=True)
            until(db, "SELECT count(*) FROM bench.snapshots", "2")
            require(report()["latest_windows"] == dict(e=[0, 1], t=[0, 2], drops=False),
                    "separate status queue windows")
            no_receipt(peer[0])
            with process(PSQL, db) as gate:
                gate.stdin.write(b"BEGIN; LOCK bench.records IN SHARE MODE; SELECT 1;\n")
                expect_line(gate.stdout, b"1")
                publish(peer, "tlm/live", encode(RECORD))
                until(db, WAITERS.format("bench.records"), "1")
                barrier = sql(db, "SELECT floor(extract(epoch FROM clock_timestamp()) * 1000000)::bigint")
                require(sql(db, COUNT) == "0", "no partial commit")
                no_receipt(peer[0])
                release(gate)
                confirm(observed, peer, RECORD)
                require(sql(db, "SELECT received_us < " + barrier +
                            " AND extract(epoch FROM observed) * 1000000 > " + barrier +
                            " FROM bench.deliveries WHERE sq=1") == "t",
                        "preserve host arrival before lock wait and database insertion afterwards")
            publish(peer, "evt", encode(BOOT_EVENT))
            confirm(observed, peer, BOOT_EVENT)
            require(sql(db, COUNT) == "2", "T and E committed")
            print("J1 two buses and event confirmed after commit", flush=True)
        with device(host) as peer:
            for sq in range(2, 14):
                record = dict(RECORD, h=True, sq=sq)
                publish(peer, "tlm/hist", encode(record))
                confirm(observed, peer, record)
            result = report()
            require(not result["order_reversals"] and result["accepted"][-1] == dict(
                ring="t", boot=1, first=1, last=13, records=13, history_first=12,
                qos_zero_first=0, internal_gap_before=None), "complete ordered history")
            require(result["sources"] == [dict(bus="0", slot="a1", frames=13),
                                          dict(bus="1", slot="a2", frames=26)], "both raw sources")
            require(sql(db, "SELECT frames->1->'bytes' FROM bench.records WHERE sq=1") ==
                    "[112, 113, 114, 115, 116, 117, 118]", "complete seven-byte frame")
            print("J2 ordered history across a device reconnect", flush=True)
        stop(live)
    with device(host) as peer:
        queued = dict(RECORD, sq=14)
        publish(peer, "tlm/live", encode(queued))
        no_receipt(peer[0])
        require(sql(db, COUNT) == "14", "no settlement from broker PUBACK")
        with process(server, env) as live:
            expect_line(live.stdout, b"subscribed")
            confirm(observed, peer, queued)
            key, raw = publication(queued, encode(queued))
            publish(peer, "recover", recovery(key, raw))
            confirm(observed, peer, queued)
            require(report()["resumed"] == 1, "same persistent session")
            print("J3 offline PUBACK, resumed server and recovery", flush=True)
            boot = dict(BOOT_EVENT, b=BOOT_EVENT["b"] + 1, sq=BOOT_EVENT["sq"] + 1)
            publish(peer, "evt", encode(boot))
            confirm(observed, peer, boot)
            history = dict(queued, h=True, tp=1798106400100)
            publish(peer, "tlm/hist", encode(history))
            confirm(observed, peer, history)
            require(sql(db, COUNT) == "16", "one durable winner across reboot")
            print("J4 new boot and deduplication under the creating boot", flush=True)
            live_copy = dict(RECORD, sq=15)
            publish(peer, "tlm/live", encode(live_copy), qos=0)
            until(db, COUNT, "17")
            no_receipt(peer[0])
            matching = dict(live_copy, h=True)
            publish(peer, "tlm/hist", encode(matching))
            confirm(observed, peer, matching)
            conflict = dict(live_copy, m0=841)
            publish(peer, "tlm/live", encode(conflict))
            confirm(observed, peer, conflict, "quarantined")
            publish(peer, "recover", bytes.fromhex(STORED["recovery"]["recovery_cbor_hex"]))
            number = receipt_number(read(peer[0]), "3.1.1", ACK,
                                    bytes.fromhex(STORED["receipt"]["receipt_cbor_hex"]))
            send(peer[0], 0x40, number)
            bad = dict(RECORD, sq=16, p=[deepcopy(RECORD["p"][0]) for _ in range(2)])
            publish(peer, "tlm/live", encode(bad))
            publish(peer, "recover", recovery(key, raw)[:-1])
            until(db, "SELECT count(*) FROM bench.deliveries WHERE disposition='unsupported'", "2")
            no_receipt(peer[0])
            report_data = report()
            require(report_data["receipt_pubacks"] == sum(observed.values()) + 1 == 21
                    and report_data["missing_receipt_pubacks"] == []
                    and report_data["recovery_deliveries"] == 3 and sql(db, COUNT) == "17"
                    and report_data["accepted"][-1]["qos_zero_first"] == 1
                    and [(r["disposition"], r["arrivals"]) for r in report_data["exceptions"]]
                    == [("conflict", 1), ("repeat", 2), ("repeat", 1), ("stored", 1), ("unsupported", 2)],
                    "separate repeats, quarantine and unsupported traffic")
            for sq in (17, 16):
                late = dict(RECORD, h=True, sq=sq)
                publish(peer, "tlm/hist", encode(late))
                confirm(observed, peer, late)
                if sq == 17:
                    require(report()["accepted"][-1]["internal_gap_before"] == 1, "detect gap")
            require(report()["order_reversals"] == [dict(ring="t", boot=1, previous=17, sq=16)],
                    "detect reversed fill despite complete final range")
            check_custody(peer, report)
            profile.write_text(json.dumps(dict(PROFILE, host=host, org="other")))
            publish(peer, "tlm/live", encode(dict(RECORD, sq=18)))
            require(live.wait(timeout=10) == 1 and sql(db, COUNT) == "19", "running profile mutation")
            no_receipt(peer[0])
            print("QoS 0, conflict, recovery, damaged inputs and mutation controls passed", flush=True)


def grant(client, resumed):
    client.settimeout(8)
    require(read(client)[0] == 0x10, "bench CONNECT")
    send(client, 0x20, bytes([resumed, 0, 0]))
    filters = b"".join(field(topic) + b"\x19" for topic in INPUTS)
    size = 3 + len(filters)
    expected = bytes([0x82, 128 | (size % 128), size // 128])
    frame = bytearray()
    while len(frame) < len(expected) + size:
        part = client.recv(len(expected) + size - len(frame))
        require(part, "complete SUBSCRIBE")
        frame.extend(part)
    require(frame[:3] == expected and frame[5:] == b"\0" + filters, "eight exact subscriptions")
    send(client, 0x90, frame[3:5] + b"\0" + b"\1" * len(INPUTS))


def check_partial_journal(db):
    claim = """INSERT INTO bench.winners (ring, boot, sq, stable, stored)
               VALUES ('t', 2, 44, 'sample', %s);"""
    record = """INSERT INTO bench.records (ring, boot, sq, frames, history, qos)
                VALUES ('t', 2, 44, '[]', FALSE, 1);"""
    delivery = """INSERT INTO bench.deliveries
                  (received_us, ring, boot, sq, suffix, qos, payload, disposition)
                  VALUES (0, 't', 2, 44, 'tlm/live', 1, 'sample', '%s');"""
    for stored, evidence, constraint in (
            ("FALSE", delivery % "accepted", "winner_requires_record"),
            ("FALSE", record, "winner_requires_delivery"),
            ("TRUE", "", "winner_requires_delivery"),
            ("TRUE", delivery % "repeat", "winner_requires_delivery"),
            ("TRUE", delivery % "accepted", "winner_requires_delivery"),
            ("TRUE", delivery % "stored" + delivery % "accepted", "one_first_delivery"),
            ("FALSE", record + delivery % "accepted" + delivery % "stored", "one_first_delivery")):
        script = "BEGIN;" + claim % stored + evidence + "COMMIT;"
        check = subprocess.run(PSQL, env=db, input=script, text=True, capture_output=True, timeout=10)
        require(check.returncode == 3 and constraint in check.stderr,
                "incomplete winner must fail its evidence constraint at commit")
    require(sql(db, "SELECT count(*) FROM bench.winners") == "0" and sql(db, COUNT) == "0"
            and sql(db, "SELECT count(*) FROM bench.deliveries") == "0",
            "partial journal must roll back completely")


def check_session_path(root, server, env):
    session = root / "bench-session"
    saved = root / "unused-session"
    session.rename(saved)
    os.mkfifo(session, 0o600)
    try:
        check = subprocess.run(server, env=env, capture_output=True, timeout=3)
        require(check.returncode == 1 and b"session directory" in check.stderr,
                "reject a non-directory before starting the bench")
        direct = dict(DATABASE_URL=(root / "bench-login").read_text(),
                      BENCH_SHA256=sha256((root / "bench.json").read_bytes()).hexdigest())
        check = subprocess.run([env["BENCH_BIN"], *START], cwd=root, env=direct,
                               capture_output=True, timeout=3)
        require(check.returncode == 1 and b"Session" in check.stderr,
                "even a direct launch must never block opening a FIFO as a directory")
    finally:
        session.unlink()
        saved.rename(session)
    for path in (session / "checkpoint", session / "checkpoint.tmp"):
        os.mkfifo(path, 0o600)
        try:
            check = subprocess.run(server, env=env, capture_output=True, timeout=3)
            require(check.returncode == 1 and b"Session" in check.stderr,
                    "reject non-regular checkpoint files before subscribing")
        finally:
            path.unlink()


def adapted_j3():
    port = 1884
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        compose_text = (HERE / "joint/compose.yaml").read_text()
        (root / "compose.yaml").write_text(compose_text.replace("8883", str(port)))
        (root / "mosquitto.conf").write_text(
            f"listener {port} 0.0.0.0\nallow_anonymous false\npassword_file /lab/server/passwd\n"
            "acl_file /lab/acl\npersistence true\npersistence_location /mosquitto/data/\n"
            "max_inflight_messages 1\nlog_dest none\n")
        (root / "acl").write_text(
            f"user {DEVICE}\ntopic read {ACK}\n" + "".join(f"topic write {t}\n" for t in INPUTS)
            + f"user fleet\ntopic write {ACK}\n" + "".join(f"topic read {t}\n" for t in INPUTS))
        with prepared_laboratory(root, DEVICE) as (host, compose):
            device_password, password = secrets.token_hex(16), secrets.token_hex(16)
            (root / "server/passwd").write_text(f"{DEVICE}:{device_password}\nfleet:{password}\n")
            compose("run", "--rm", "--no-deps", "-v", "./server:/tmp", "--entrypoint",
                    "mosquitto_passwd", "keeper", "-U", "/tmp/passwd")
            compose("up", "-d", "--wait", "broker")
            login = root / "mqtt-login.json"
            login.write_text(json.dumps(dict(username="fleet", password=password)))
            with postgres() as url, device(host, port=port, password=device_password) as peer:
                db, env, server, report = prepare(root, host, url, adapted_port=port)
                observed = Counter()
                with process(server, env) as live:
                    expect_line(live.stdout, b"subscribed")
                    publish(peer, "meta", cbor(META), retained=True)
                    publish(peer, "tlm/live", encode(RECORD))
                    confirm(observed, peer, RECORD)
                    stop(live)
                queued = dict(RECORD, sq=2)
                publish(peer, "tlm/live", encode(queued))
                publish(peer, "evt", encode(BOOT_EVENT))
                no_receipt(peer[0])
                require(sql(db, COUNT) == "1", "publisher PUBACK alone does not settle either ring")
                with process(server, env) as live:
                    expect_line(live.stdout, b"subscribed")
                    confirm(observed, peer, queued)
                    confirm(observed, peer, BOOT_EVENT)
                    publish(peer, "tlm/hist", encode(dict(queued, h=True)))
                    confirm(observed, peer, queued)
                    stop(live)
                login.unlink()
                result = report()
                require(result["connections"] == 2 and result["resumed"] == 1
                        and result["receipt_pubacks"] == 4 and not result["missing_receipt_pubacks"]
                        and sql(db, COUNT) == "3", "authenticated restart and replay settle once")
                require(result["mode"] == "adapted-j3-plaintext-engineering-only",
                        "distinguish non-isolated evidence after credential disposal")
                login.write_text(json.dumps(dict(username="fleet", password=password)))
                with process(server, env) as live, process(PSQL, db) as gate:
                    expect_line(live.stdout, b"subscribed")
                    gate.stdin.write(b"BEGIN; LOCK bench.records IN SHARE MODE; SELECT 1;\n")
                    expect_line(gate.stdout, b"1")
                    publish(peer, "tlm/live", encode(dict(RECORD, sq=3)))
                    until(db, WAITERS.format("bench.records"), "1")
                    login.write_text(json.dumps(dict(username="fleet", password=device_password)))
                    release(gate)
                    require(live.wait(timeout=8) == 1 and sql(db, COUNT) == "3"
                            and sql(db, "SELECT count(*) FROM bench.winners") == "3",
                            "login mutation before commit rolls back the claim and both sources")
                    no_receipt(peer[0])
                print("Adapted J3 authenticated restart, both rings and deduplication", flush=True)


def check_j3_login():
    with socket.socket() as listener, tempfile.TemporaryDirectory() as directory, postgres() as url:
        root = Path(directory)
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        listener.settimeout(8)
        host, port = listener.getsockname()
        login = root / "mqtt-login.json"
        username, password = secrets.token_hex(5), secrets.token_hex(12)
        original = json.dumps(dict(username=username, password=password))
        login.write_text(original)
        db, env, server, report = prepare(root, host, url, adapted_port=port)
        login.write_text(json.dumps(dict(username=username, password=secrets.token_hex(12))))
        changed = subprocess.run(server, env=env, capture_output=True, timeout=10)
        require(changed.returncode == 1, "reject changed login before CONNECT")
        login.write_text(original)
        with process(server, env) as live, listener.accept()[0] as client:
            client.settimeout(5)
            header, packet = read(client)
            identity = "fiq-bench-" + db["PGDATABASE"].removeprefix("mqtt_joint_")
            require(header == 0x10 and packet.startswith(field("MQTT") + b"\x05\xc0")
                    and packet.endswith(field(identity) + field(username) + field(password)),
                    "authenticated MQTT 5 CONNECT with persistent client ID")
            send(client, 0x20, b"\x00\x86\x00")
            require(live.wait(timeout=5) == 1, "authentication refusal cannot fall back or retry")
            output = live.stdout.read() + live.stderr.read() + changed.stdout + changed.stderr
            require(username.encode() not in output and password.encode() not in output,
                    "private login absent from diagnostics")
        require(report()["connections"] == 0, "authentication refusal cannot subscribe")


def check_stop():
    # Bind a unique loopback address before launching the server. Only this
    # peer can hold back the receipt PUBACK at a deterministic boundary.
    with socket.socket() as listener, tempfile.TemporaryDirectory() as directory, postgres() as url:
        host = "127." + ".".join(str(octet) for octet in os.urandom(3))
        listener.bind((host, 1883))
        listener.listen(1)
        listener.settimeout(8)
        db, env, server, report = prepare(Path(directory), host, url)
        check_session_path(Path(directory), server, env)
        check_partial_journal(db)
        with process(PSQL, db) as gate:
            gate.stdin.write(b"BEGIN; LOCK bench.binding IN ACCESS EXCLUSIVE MODE; SELECT 1;\n")
            expect_line(gate.stdout, b"1")
            with process(server, env) as blocked:
                until(db, WAITERS.format("bench.binding"), "1")
                require(blocked.wait(timeout=8) == 1, "bound startup while binding is unavailable")
            release(gate)
        require(report()["connections"] == 0, "expired startup cannot subscribe")
        for resumed in (False, True):
            with process(server, env) as live, listener.accept()[0] as client:
                grant(client, resumed)
                expect_line(live.stdout, b"subscribed")
                if not resumed:
                    publish((client, b"\0"), "meta", cbor(META), retained=True)
                body = field(EVENT) + b"\0\3\0" + bytes.fromhex(BOOT["publish_cbor_hex"])
                client.sendall(bytes([0x32, 128 | (len(body) % 128), 1]) + body)
                number = check_receipt(read(client), "5.0")
                live.send_signal(signal.SIGINT if resumed else signal.SIGTERM)
                expect_line(live.stdout, b"stopping")
                if not resumed:
                    send(client, 0x40, number)
                    puback(client, 3)
                    require(live.wait(timeout=8) == 0 and report()["receipt_pubacks"] == 1,
                            "stop completes the receipt exchange before returning success")
                else:
                    client.shutdown(socket.SHUT_RDWR)
                    require(live.wait(timeout=8) == 1, "an uncertain stop must fail")
        require(sql(db, COUNT) == "1" and len(report()["missing_receipt_pubacks"]) == 1,
                "restart preserves the winner and records the unconfirmed exchange")
        with process(server, env) as retry:
            require(retry.wait(timeout=8) == 1 and b"Session" in retry.stderr.read(256),
                    "refuse to replay an unresolved receipt on restart")


def run():
    os.umask(0o077)
    require(len(sys.argv) == 1, "no external settings")
    check_j3_login()
    adapted_j3()
    check_stop()
    for check in (check_history, check_epochs, exercise):
        isolated_drill(check)
    print("In-flight shutdown, first outcomes, QoS 1 order and rollback controls passed.", flush=True)


def isolated_drill(check):
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        compose_text = (HERE / "joint/compose.yaml").read_text()
        (root / "compose.yaml").write_text(compose_text.replace("8883", "1883"))
        (root / "acl").touch()
        (root / "mosquitto.conf").write_text(
            "listener 1883 0.0.0.0\nallow_anonymous true\npersistence true\n"
            "persistence_location /mosquitto/data/\nmax_inflight_messages 1\nlog_dest none\n")
        with prepared_laboratory(root, DEVICE) as (host, compose):
            compose("up", "-d", "--wait", "broker")
            with postgres() as url:
                check(root, host, url)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminate)
    run()
