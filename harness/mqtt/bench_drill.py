"""Accelerated plaintext J1-J4 with an internal-only broker. Accept no external settings."""
from collections import Counter
from copy import deepcopy
from contextlib import contextmanager
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from bench import START
from boot import terminate
from canrover import STORED, cbor, publication, recovery
from fms import ACK, DEVICE, publish
from ingest import (PSQL, WAITERS, expect_line, field, no_receipt, prepared_laboratory,
                    process, read, receipt_number, require, send, sql, stop, until)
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
def device(host):
    with socket.create_connection((host, 1883), timeout=10) as client:
        send(client, 0x10, field("MQTT") + bytes.fromhex("04 02 003c") + field(DEVICE))
        require(read(client) == (0x20, b"\0\0"), "device connected")
        send(client, 0x82, b"\0\1" + field(ACK) + b"\1")
        require(read(client) == (0x90, b"\0\1\1"), "device ack subscription")
        yield (client, b"")
        send(client, 0xe0, b"")


def exercise(root, host, url):
    env = dict(PATH=os.environ["PATH"], BENCH_BIN=os.environ["BENCH_BIN"])
    db = database(url)
    profile = root / "bench.json"
    frozen = json.dumps(dict(PROFILE, host=host))
    profile.write_text(frozen)

    def command(action, *args):
        return [sys.executable, "-IB", HERE / "bench.py", action, profile, *args]

    def report():
        return json.loads(subprocess.check_output(command("report"), env=env, timeout=15))

    server = command("serve", *START)
    subprocess.run(command("prepare"), env=dict(env, DATABASE_URL=url), check=True, timeout=30)
    require(report()["connections"] == 0, "preparation stays offline")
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
                require(sql(db, COUNT) == "0", "no partial commit")
                no_receipt(peer[0])
                release(gate)
                confirm(observed, peer, RECORD)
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
            profile.write_text(json.dumps(dict(PROFILE, host=host, org="other")))
            publish(peer, "tlm/live", encode(dict(RECORD, sq=18)))
            require(live.wait(timeout=10) == 1 and sql(db, COUNT) == "19", "running profile mutation")
            no_receipt(peer[0])
            print("QoS 0, conflict, recovery, damaged inputs and mutation controls passed", flush=True)


def run():
    os.umask(0o077)
    require(len(sys.argv) == 1, "no external settings")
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
                exercise(root, host, url)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminate)
    run()
