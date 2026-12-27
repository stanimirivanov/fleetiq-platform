"""Restore a synthetic FMS database after the device released two E records."""
from contextlib import contextmanager
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
from urllib.parse import urlsplit
import uuid

sys.path.insert(0, str(Path(__file__).resolve().parent))
from application import deliver
from boot import BOOT, inventory, subscriber, terminate
from canrover import RECORDS, cbor
from fms import DEVICE, admission, configure, publish, publisher
from ingest import (PSQL, component, database, laboratory, no_receipt, require, run_quiet,
                    sql, until)
from state import ADAPTER, SAMPLES

CHECKS = """SELECT count(*) FROM ingestion.canrover_sequence_checks
            WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01' AND ring = 'e'"""
LOST = """SELECT event_key, severity, ring, sq FROM ingestion.canrover_loss_events
          WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01'"""
EXPECTED = "data.lost|2|e|[[1130, 1131]]"


@contextmanager
def restore(db, url, backup):
    # The source comes exclusively from ingest.database's disposable loopback
    # fixture. Restore into a second empty database. Never replace the source.
    admin = dict(db, PGDATABASE="postgres")
    name = "mqtt_" + uuid.uuid4().hex
    try:
        sql(admin, f"CREATE DATABASE {name} TEMPLATE template0;")
    except BaseException:
        print("Check uncertain disposable database " + name, file=sys.stderr)
        raise
    try:
        restored = dict(db, PGDATABASE=name)
        run_quiet("restore", PSQL, input=backup, env=restored, stdout=subprocess.DEVNULL, timeout=60)
        yield restored, urlsplit(url)._replace(path="/" + name).geturl()
    finally:
        try:
            sql(admin, f"DROP DATABASE {name};")
        except BaseException:
            print("Check disposable database " + name, file=sys.stderr)
            raise


def heartbeat(peer, up, oldest):
    payload = dict(SAMPLES["hb"]["display"], b=412, up=up, q=dict(e=[oldest, 1132], t=[0, 0]))
    publish(peer, "status", cbor(payload), retained=True)
    no_receipt(peer[0])


def inspect_views(db):
    # A disposable, non-login role checks the three views without raw
    # custody or checkpoint access. Disconnect also rolls the role back.
    role = "reader_" + uuid.uuid4().hex
    rows = sql(db, f"""BEGIN;
        CREATE ROLE {role} NOLOGIN;
        GRANT {role} TO CURRENT_USER WITH SET TRUE;
        GRANT USAGE ON SCHEMA ingestion TO {role};
        GRANT SELECT ON ingestion.canrover_loss_events, ingestion.canrover_drop_reports,
            ingestion.canrover_drop_ranges TO {role};
        SET LOCAL ROLE {role};
        SELECT has_table_privilege('ingestion.canrover_events', 'SELECT'),
            has_table_privilege('ingestion.canrover_sequence_checks', 'SELECT');
        {LOST};
        SELECT ring, epoch_boot, records, stuck FROM ingestion.canrover_drop_reports
            WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01';
        SELECT ring, epoch_boot, outstanding, confirmed FROM ingestion.canrover_drop_ranges
            WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01';
        ROLLBACK;""")
    require(rows.splitlines() == ["f|f", EXPECTED, "t|0|2|1", "t|0|{}|{[0,3)}"],
            "restricted reader sees only the expected evidence")


def exercise(lab, workers, host, binaries, db, url, version, level):
    for source in (binaries / "examples/boot_subscriber", binaries / "fleetiq-protocol-live"):
        shutil.copy(source, workers / source.name)
    (lab / "session").mkdir()
    (lab / "inventory.json").write_text(json.dumps(inventory(json.loads((lab / "acl").read_text()))))
    command = [workers / "boot_subscriber", host, "--application"]
    with subscriber(command, {"DATABASE_URL": url}, lab):
        until(db, ADAPTER, "1|subscribed")
        with publisher(lab, host, level) as peer:
            heartbeat(peer, 1, 1129)
            heartbeat(peer, 2, 1129)
            until(db, CHECKS, "1")
            deliver(peer, db, version, BOOT["record"], 1)
            backup = run_quiet("backup", ["pg_dump"], env=db, stdout=subprocess.PIPE, timeout=60)
            event = dict(pv=[1, 1], mt="evt", b=412, sq=1130, m=1000, tq={"src": "none"},
                         k="sensor.future", src="a3", sev=2)
            alarm = next(r["record"] for r in RECORDS if r["name"] == "E2-alarm")
            deliver(peer, db, version, event, 2)
            deliver(peer, db, version, alarm, 3)
    with restore(db, url, backup) as (restored, restored_url):
        require(sql(restored, "SELECT ring_sequence FROM ingestion.canrover_events") == "1129",
                "restore predates both released records")
        for generation in (2, 3):
            with subscriber(command, {"DATABASE_URL": restored_url}, lab):
                until(restored, ADAPTER, f"{generation}|subscribed")
                with publisher(lab, host, level) as peer:
                    # Repeat the last retained report even on a resumed session.
                    if generation == 2:
                        heartbeat(peer, 2, 1129)
                        heartbeat(peer, 3, 1132)
                        until(restored, CHECKS, "2")
                        require(sql(restored, LOST) == "", "no loss before confirmation")
                        heartbeat(peer, 4, 1132)
                    else:
                        heartbeat(peer, 4, 1132)
                        heartbeat(peer, 5, 1132)
                    until(restored, CHECKS, str(generation + 1))
                    require(sql(restored, LOST) == EXPECTED, "one exact loss event after restore")
                    if generation == 3:
                        drop = dict(pv=[1, 0], mt="evt", b=412, sq=1132, m=2000,
                                    tq={"src": "none"}, k="queue.dropped", src="dev", sev=2,
                                    d={"ring": "t", "from": 0, "to": 2, "recs": 2, "stuck": 1})
                        deliver(peer, restored, version, drop, 2)
                        inspect_views(restored)


def main():
    require(len(sys.argv) == 2 and os.getuid() and os.environ.get("FLEETIQ_DEPLOY")
            and os.environ.get("DATABASE_URL"), "check restore prerequisites")
    binaries = Path(sys.argv[1]).resolve(strict=True)
    os.umask(0o077)
    for version, level in (("3.1.1", 4), ("5.0", 5)):
        with (tempfile.TemporaryDirectory(dir="/dev/shm", prefix="fms-loss-") as directory,
              tempfile.TemporaryDirectory(prefix="fms-worker-") as workers):
            lab = Path(directory)
            artifact = component(lab, binaries, canrover=True, guest_dir="target/application-guest")
            (lab / "digest").write_bytes(sha256(artifact).digest())
            with (database(binaries, artifact, canrover=True) as (db, url),
                  laboratory(lab, DEVICE, localhost=True) as (host, compose)):
                configure(lab)
                compose("up", "-d", "--wait", "broker")
                admission(lab, host)
                exercise(lab, Path(workers), host, binaries, db, url, version, level)
        print(version, "backup, two later receipts, restore, one E loss, restart and cleanup passed")


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminate)
    try:
        main()
    except Exception as error:
        raise SystemExit(f"CANRover restore incomplete ({type(error).__name__})") from None
