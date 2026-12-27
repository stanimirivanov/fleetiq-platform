"""Synthetic recover publications through the isolated live boot subscriber."""
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import signal
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from boot import BOOT, COUNTS, HISTORY, inventory, observed, snapshot, subscriber, terminate
from canrover import STORED, entry, receipt, recovery
from fms import ACK, DEVICE, PREFIX, admission, configure, publish, publisher
from ingest import (component, database, laboratory, no_receipt, read, receipt_number, require,
                    send, sql)

QUARANTINE = """SELECT q.reason, encode(q.payload, 'hex'), encode(q.stable_bytes, 'hex'),
                       encode(q.digest, 'hex'), o.outcome, a.status
                FROM ingestion.canrover_quarantine q
                JOIN ingestion.canrover_operator_alerts a USING (tenant_id, delivery_id)
                JOIN ingestion.canrover_outcomes o USING (tenant_id, message_id)
                WHERE q.tenant_id = 'tenant-a' AND q.ring = 't'
                ORDER BY q.delivery_id"""


def exercise(lab, state, host, binaries, db, url, version, level):
    for source in (binaries / "examples/boot_subscriber", binaries / "fleetiq-protocol-live"):
        shutil.copy(source, state / source.name)
    (lab / "session").mkdir()
    (lab / "inventory.json").write_text(json.dumps(inventory(json.loads((lab / "acl").read_text()))))
    sql(db, "CREATE SCHEMA lab; CREATE TABLE lab.snapshots (topic text NOT NULL, payload bytea NOT NULL);")
    normal = recovery(BOOT["identity"], bytes.fromhex(BOOT["digest_input_hex"]))
    stored = STORED["recovery"]["recovery_cbor_hex"]
    first = None
    copies = []
    markers = []
    for attempt in (1, 2):
        with publisher(lab, host, level) as peer:
            markers.append(snapshot(peer, "meta", attempt, True))
            markers.append(snapshot(peer, "status", attempt, True))
        with subscriber([state / "boot_subscriber", host], {"DATABASE_URL": url}, lab):
            observed(db, markers)
            with publisher(lab, host, level) as peer:
                client = peer[0]
                for payload, expected in (
                        (normal, receipt([entry(BOOT, "accepted")])),
                        (bytes.fromhex(stored), bytes.fromhex(STORED["receipt"]["receipt_cbor_hex"]))):
                    publish(peer, "recover", payload)
                    number = receipt_number(read(client), version, ACK, expected)
                    # Terminate MQTT at the test peer. Lose the first application
                    # response before journal release and retry after restart.
                    send(client, 0x40, number)
                    require(sql(db, COUNTS) == "1|1|1|0", "one boot handoff")
                    row = sql(db, HISTORY).split("|")
                    require(row[13:20] == [PREFIX + "recover", "1", "f", normal.hex(),
                                           BOOT["digest_input_hex"], "accepted", "pending"]
                            and (first is None or row == first), "immutable recovered boot")
                    first = row
                copies.append("|".join(["stored" if attempt == 1 else "repeat", stored,
                                        STORED["digest_input_hex"], STORED["receipt_digest_hex"],
                                        "quarantined", "pending"]))
                require(sql(db, QUARANTINE) == "\n".join(copies), "stored custody at receipt")
                # A subsequent marker proves subscriber settlement before restart.
                markers.append(snapshot(peer, "status", attempt, False))
                observed(db, markers)
                no_receipt(client)
        print(version, "attempt", attempt, "one boot, one stored outcome, alerts", len(copies))


def main():
    require(len(sys.argv) == 2 and os.getuid() and os.environ.get("FLEETIQ_DEPLOY")
            and os.environ.get("DATABASE_URL"), "check recovery prerequisites")
    binaries = Path(sys.argv[1]).resolve(strict=True)
    os.umask(0o077)
    for version, level in (("3.1.1", 4), ("5.0", 5)):
        with (tempfile.TemporaryDirectory(dir="/dev/shm", prefix="fms-recover-") as directory,
              tempfile.TemporaryDirectory(dir="/var/tmp", prefix="fms-state-") as state):
            lab = Path(directory)
            artifact = component(lab, binaries, canrover=True)
            (lab / "digest").write_bytes(sha256(artifact).digest())
            with (database(binaries, artifact, canrover=True) as (db, url),
                  laboratory(lab, DEVICE, localhost=True) as (host, compose)):
                configure(lab)
                compose("up", "-d", "--wait", "broker")
                admission(lab, host)
                exercise(lab, Path(state), host, binaries, db, url, version, level)
        print(version, "cleanup passed")


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminate)
    try:
        main()
    except Exception as error:
        raise SystemExit(f"CANRover recovery incomplete ({type(error).__name__})") from None
