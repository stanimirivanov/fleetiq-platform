"""Stop the application through receipt, then drain without a broker or subscriber."""
from contextlib import contextmanager
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import signal
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from boot import BOOT, inventory, subscriber, terminate
from canrover import RECORDS, cbor, publication, receipt
from fms import ACK, DEVICE, admission, configure, publish, publisher
from ingest import (component, database, laboratory, no_receipt, read, receipt_number, require, run_quiet,
                    send, sql, until)
from state import ADAPTER, SAMPLES

PENDING = """SELECT count(*), count(available_at), count(r.message_id)
             FROM ingestion.canrover_application_progress p
             LEFT JOIN ingestion.canrover_application_results r USING (tenant_id, message_id)"""
RESULTS = """SELECT ring, boot, ring_sequence, clock_source, source_ms, event_key, source_slot,
                    uptime_seconds, dropped, quarantined
             FROM ingestion.canrover_application_inputs i
             JOIN ingestion.canrover_application_results USING (tenant_id, message_id)
             JOIN ingestion.canrover_application_progress USING (tenant_id, message_id, generation)
             WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01' AND available_at IS NULL
             ORDER BY ring, ring_sequence"""
EXPECTED = """e|412|1129|none|850|device.boot|dev|||
e|412|1130|none|1000|sensor.future|a3|||
t|412|1129|none|1024|||1|3|9
t|412|17192|gnss|1798107300000|||1632|0|"""


@contextmanager
def isolated_database(binaries, artifact):
    created = False
    try:
        with database(binaries, artifact, canrover=True) as (db, url):
            role = db["PGDATABASE"]
            require(re.fullmatch("mqtt_[a-f0-9]{32}", role), "disposable database")
            secret = secrets.token_hex(24)
            try:
                sql(db, f"CREATE ROLE {role} LOGIN PASSWORD '{secret}';")
            except BaseException:
                # A lost response cannot establish ownership.
                print("Check uncertain disposable role " + role, file=sys.stderr)
                raise
            created = True
            sql(db, f"""GRANT USAGE ON SCHEMA public, metadata, ingestion TO {role};
                GRANT SELECT ON public._sqlx_migrations, metadata.tenants,
                    ingestion.canrover_application_inputs, ingestion.canrover_application_progress TO {role};
                GRANT EXECUTE ON FUNCTION ingestion.canrover_lease_time() TO {role};
                GRANT UPDATE (runtime_lock_guard) ON metadata.tenants TO {role};
                GRANT UPDATE (generation, available_at) ON ingestion.canrover_application_progress TO {role};
                GRANT INSERT ON ingestion.canrover_application_results TO {role};""")
            worker = dict(db, PGUSER=role, PGPASSWORD=secret)
            require(sql(worker, """SELECT has_table_privilege('ingestion.accepted_messages', 'SELECT'),
                       has_table_privilege('ingestion.canrover_events', 'SELECT'),
                       has_table_privilege('ingestion.canrover_quarantine', 'SELECT'),
                       has_table_privilege('ingestion.canrover_application_work', 'SELECT'),
                       has_schema_privilege('ingestion', 'CREATE'),
                       has_column_privilege('metadata.tenants', 'is_active', 'UPDATE')""") == "f|f|f|f|f|f",
                    "restricted login")
            worker_url = f"postgresql://{role}:{secret}@{db['PGHOST']}:{db['PGPORT']}/{role}"
            yield db, url, worker_url
    finally:
        if created:
            sql(dict(db, PGDATABASE="postgres"), f"DROP ROLE {role};")


CURRENT = """SELECT boot, alarm_id, alarm_key, bus FROM ingestion.canrover_current_device_alarms"""
HISTORY = """SELECT boot, ring_sequence, alarm_id, alarm_key, bus, active, source_ms
             FROM ingestion.canrover_device_alarm_history ORDER BY ring_sequence"""
TRANSITIONS = """412|1131|1131|can.bus_off|0|t|1798106430100
412|1132|1131|can.bus_off|0|f|1798106431100"""


def deliver(peer, db, version, record, total):
    wire = cbor(record)
    identity, stable = publication(record, wire)
    expected = receipt([[*identity, "accepted", sha256(stable).digest()[:16]]])
    publish(peer, record["mt"], wire)
    number = receipt_number(read(peer[0]), version, ACK, expected)
    send(peer[0], 0x40, number)
    require(sql(db, PENDING) == f"{total}|{total}|0", "committed debt at receipt")


def events(peer, db, version):
    boot = BOOT["record"]
    diag = next(r["record"] for r in RECORDS if r["name"] == "T5-diagnostics")
    event = dict(pv=[1, 1], mt="evt", b=412, sq=1130, m=1000, tq={"src": "none"},
                 k="sensor.future", src="a3", sev=2)
    counters = dict(pv=[1, 0], mt="diag", b=412, sq=1129, m=1024, tq={"src": "none"},
                    up=1, q={"drop": 3, "quar": 9})
    for record, total in ((boot, 1), (counters, 2), (dict(boot, h=True), 2),
                          (event, 3), (diag, 4)):
        deliver(peer, db, version, record, total)


def alarms(peer, db, version):
    active = next(r["record"] for r in RECORDS if r["name"] == "E2-alarm")
    clear = dict(active, sq=1132, st="cleared", t=active["t"] + 1000, tp=active["tp"] + 1000)
    deliver(peer, db, version, active, 1)
    deliver(peer, db, version, clear, 2)
    hb = SAMPLES["hb"]["display"]
    for end, listed, expected in ((1132, [["can.bus_off", "dev", 1131, 0]], "412|1131|can.bus_off|0"),
                                  (1133, [], "")):
        status = dict(hb, b=412, q=dict(hb["q"], e=[0, end]), alm=listed)
        publish(peer, "status", cbor(status), retained=True)
        until(db, CURRENT, expected)
        no_receipt(peer[0])
    for record in (active, clear, clear, active):
        deliver(peer, db, version, dict(record, h=True), 2)
        require(sql(db, CURRENT) == "" and sql(db, HISTORY) == "", "no reopening during outage")


def exercise(lab, state, host, binaries, db, url, version, level, scenario):
    for source in (binaries / "examples/boot_subscriber", binaries / "fleetiq-protocol-live"):
        shutil.copy(source, state / source.name)
    (lab / "session").mkdir()
    (lab / "inventory.json").write_text(json.dumps(inventory(json.loads((lab / "acl").read_text()))))
    command = [state / "boot_subscriber", host, "--application"]
    with subscriber(command, {"DATABASE_URL": url}, lab):
        until(db, ADAPTER, "1|subscribed")
        with publisher(lab, host, level) as peer:
            scenario(peer, db, version)
    require(sql(db, ADAPTER) == "1|disconnected", "subscriber stopped")


def main():
    require(len(sys.argv) == 2 and os.getuid() and os.environ.get("FLEETIQ_DEPLOY")
            and os.environ.get("DATABASE_URL"), "check application prerequisites")
    binaries = Path(sys.argv[1]).resolve(strict=True)
    os.umask(0o077)
    for version, level in (("3.1.1", 4), ("5.0", 5)):
        for scenario in (events, alarms):
            drill(binaries, version, level, scenario)


def drill(binaries, version, level, scenario):
    with (tempfile.TemporaryDirectory(dir="/dev/shm", prefix="fms-application-") as directory,
          tempfile.TemporaryDirectory(prefix="fms-worker-") as workers):
        lab = Path(directory)
        artifact = component(lab, binaries, canrover=True, guest_dir="target/application-guest")
        (lab / "digest").write_bytes(sha256(artifact).digest())
        with isolated_database(binaries, artifact) as (db, url, worker_url):
            with laboratory(lab, DEVICE, localhost=True) as (host, compose):
                configure(lab)
                compose("up", "-d", "--wait", "broker")
                admission(lab, host)
                exercise(lab, Path(workers), host, binaries, db, url, version, level, scenario)
            for _ in range(2):
                run_quiet("offline application", [binaries / "examples/application_consumer"],
                          env={"DATABASE_URL": worker_url}, cwd=workers, timeout=30)
                if scenario is events:
                    require(sql(db, PENDING) == "4|0|4", "one completion per input")
                    require(sql(db, RESULTS) == EXPECTED, "original records and counters")
                else:
                    require(sql(db, PENDING) == "2|0|2", "one completion per alarm")
                    require(sql(db, HISTORY) == TRANSITIONS, "both original transitions")
                    require(sql(db, CURRENT) == "", "newer status still wins")
    print(version, scenario.__name__, "offline receipts, restricted catch-up, restart and cleanup passed")


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminate)
    try:
        main()
    except Exception as error:
        raise SystemExit(f"CANRover application incomplete ({type(error).__name__})") from None
