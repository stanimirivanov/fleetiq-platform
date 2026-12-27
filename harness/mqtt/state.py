"""Retained FMS state through the real subscriber, isolated guest and PostgreSQL."""
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import signal
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from boot import COUNTS, inventory, subscriber, terminate
from canrover import PROFILE, cbor
from fms import DEVICE, PREFIX, admission, configure, publish, publisher
from ingest import (component, database, field, laboratory, no_receipt, read, require, send,
                    sql, until)

SAMPLES = json.loads((PROFILE / "state-examples.json").read_text())
ADAPTER = """SELECT generation, state FROM ingestion.mqtt_subscriber_evidence
             WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01'"""
REPORTS = """SELECT encode(payload, 'hex'), advanced, queue_alert FROM ingestion.canrover_snapshots
             WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01' ORDER BY evidence_id"""


def exercise(lab, state, host, binaries, db, url, level):
    for source in (binaries / "examples/boot_subscriber", binaries / "fleetiq-protocol-live"):
        shutil.copy(source, state / source.name)
    (lab / "session").mkdir()
    (lab / "inventory.json").write_text(json.dumps(inventory(json.loads((lab / "acl").read_text()))))
    command = [state / "boot_subscriber", host, "--state"]
    # Install a retained Will before the first normaliser subscription.
    will = cbor(SAMPLES["will"]["display"])
    with publisher(lab, host, level) as peer:
        client, props = peer
        if level == 5:
            send(client, 0x33, field(PREFIX + "status") + b"\0\2" + props + will)
            header, body = read(client)
            require(header == 0x40 and body in (b"\0\2\x10", b"\0\2\x10\0"),
                    "no subscription before state restoration")
        else:
            publish(peer, "status", will, retained=True)
    expected = [will.hex() + "|f|"]
    with subscriber(command, {"DATABASE_URL": url}, lab):
        until(db, ADAPTER, "1|subscribed")
        until(db, REPORTS, expected[0])
        with publisher(lab, host, level) as peer:
            for name, progress, alert in (("meta", "f", ""), ("birth", "t", ""),
                                          ("change", "t", "raised")):
                display = SAMPLES[name]["display"]
                payload = cbor(display if name == "meta" else dict(display, cn=2))
                publish(peer, display["mt"], payload, retained=True)
                expected.append("|".join((payload.hex(), progress, alert)))
                until(db, REPORTS, "\n".join(expected))
                no_receipt(peer[0])
    require(sql(db, ADAPTER) == "1|disconnected", "adapter disconnect")
    with publisher(lab, host, level) as peer:
        # A queued retry, a delayed Will and a mismatched device must leave
        # the alert untouched. The next valid report proves all three settled.
        publish(peer, "status", cbor(dict(SAMPLES["change"]["display"], cn=2)), retained=True)
        publish(peer, "status", will, retained=True)
        wrong = cbor(dict(SAMPLES["hb"]["display"], cn=2, did="OTHER"))
        publish(peer, "status", wrong, retained=True)
        with subscriber(command, {"DATABASE_URL": url}, lab):
            until(db, ADAPTER, "2|subscribed")
            until(db, """SELECT encode(payload, 'hex') FROM ingestion.canrover_quarantine
                         JOIN ingestion.canrover_operator_alerts USING (tenant_id, delivery_id)
                         WHERE reason = 'identity' AND status = 'pending'""", wrong.hex())
            require(sql(db, REPORTS) == "\n".join(expected), "original report and alert")
            no_receipt(peer[0])
            heartbeat = cbor(dict(SAMPLES["hb"]["display"], cn=2))
            publish(peer, "status", heartbeat, retained=True)
            expected.append(heartbeat.hex() + "|t|cleared")
            until(db, REPORTS, "\n".join(expected))
            no_receipt(peer[0])
    require(sql(db, ADAPTER) == "2|disconnected", "resumed adapter disconnect")
    require(sql(db, COUNTS) == "0|0|0|0", "no event or application work")


def main():
    require(len(sys.argv) == 2 and os.getuid() and os.environ.get("FLEETIQ_DEPLOY")
            and os.environ.get("DATABASE_URL"), "check state prerequisites")
    binaries = Path(sys.argv[1]).resolve(strict=True)
    os.umask(0o077)
    for sample in SAMPLES.values():
        require(cbor(sample["display"]).hex() == sample["cbor_hex"], "state example encoding")
    for version, level in (("3.1.1", 4), ("5.0", 5)):
        with (tempfile.TemporaryDirectory(dir="/dev/shm", prefix="fms-state-") as directory,
              tempfile.TemporaryDirectory(prefix="fms-worker-") as workers):
            lab = Path(directory)
            artifact = component(lab, binaries, canrover=True)
            (lab / "digest").write_bytes(sha256(artifact).digest())
            with (database(binaries, artifact, canrover=True) as (db, url),
                  laboratory(lab, DEVICE, localhost=True) as (host, compose)):
                configure(lab)
                compose("up", "-d", "--wait", "broker")
                admission(lab, host)
                exercise(lab, Path(workers), host, binaries, db, url, level)
        print(version, "retained state, alert reconciliation and cleanup passed")


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminate)
    try:
        main()
    except Exception as error:
        raise SystemExit(f"CANRover state incomplete ({type(error).__name__})") from None
