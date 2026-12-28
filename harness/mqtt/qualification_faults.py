from collections.abc import Callable
from dataclasses import dataclass
from hashlib import sha256
from pathlib import Path

from application import PENDING
from boot import BOOT, COUNTS, BootSender, Endpoint, check_receipt, exchange, history, relay_boot, subscriber
from canrover import STORED, cbor, entry, publication, receipt, recovery
from fms import ACK, publish
from ingest import (PSQL, expect_line, no_receipt, process, puback, read, receipt_number, require,
                    run_quiet, send, sql, until)
from normaliser import audit, blocked_by, release
from state import ADAPTER

WAITER = """SELECT a.pid FROM pg_stat_activity a
            JOIN pg_locks l ON a.pid = l.pid
            WHERE a.datname = current_database() AND a.usename = current_user
              AND a.application_name = 'fms-qualification'
              AND l.relation = 'ingestion.canrover_application_work'::regclass
              AND l.mode = 'RowExclusiveLock' AND NOT l.granted"""
RETIRE = """BEGIN;
            UPDATE ingestion.protocol_route_heads SET revision = 2
            WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01'
              AND channel_id = 'lab-a' AND revision = 1;
            INSERT INTO ingestion.protocol_route_revisions
                (tenant_id, device_asset_id, channel_id, revision, actor_id, recorded_at_ms)
            VALUES ('tenant-a', 'asset-01', 'lab-a', 2, 'operator-a', 3);
            COMMIT;"""
SETTLED = """SELECT outcome FROM ingestion.canrover_receipt_timings
             WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01' AND ring = 'e'
               AND boot = 412 AND ring_sequence = 1129 AND NOT recovery"""
ROUTE = """SELECT revision, protocol_package_id, protocol_package_version
           FROM ingestion.protocol_route_heads
           JOIN ingestion.protocol_route_revisions USING (tenant_id, device_asset_id, channel_id, revision)
           WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01' AND channel_id = 'lab-a'"""
QUARANTINE = """SELECT reason, encode(payload, 'hex'), encode(digest, 'hex'), outcome, status
                FROM ingestion.canrover_quarantine
                JOIN ingestion.canrover_operator_alerts USING (tenant_id, delivery_id)
                JOIN ingestion.canrover_outcomes USING (tenant_id, message_id)
                ORDER BY delivery_id"""


@dataclass(frozen=True, repr=False)
class Assignment:
    endpoint: Endpoint
    binaries: Path
    state: Path
    db: dict
    url: str
    worker_url: str
    compose: Callable[..., str]

    def subscriber(self, *, expect_rejection=False):
        command = [self.state / "boot_subscriber", self.endpoint.host, "--normaliser"]
        env = {"DATABASE_URL": self.url + "?application_name=fms-qualification"}
        if expect_rejection:
            return process(command, env, cwd=self.endpoint.lab)
        return subscriber(command, env, self.endpoint.lab)

    def drain(self):
        run_quiet("restricted consumer", [self.binaries / "examples/application_consumer"],
                  env={"DATABASE_URL": self.worker_url}, timeout=30)

    def retire(self):
        require(sql(self.db, ROUTE) == "1|canrover.fms|1", "active CANRover route")
        sql(self.db, RETIRE)
        require(sql(self.db, ROUTE) == "2||", "retired CANRover route")

    def denied_restart(self):
        with self.subscriber(expect_rejection=True) as live:
            require(live.wait(timeout=10) == 1, "retired profile cannot resume")


def fence(compose):
    broker = compose("ps", "-q", "--status", "running", "broker")
    require(len(broker.splitlines()) == 1, "one running private broker")
    compose("stop", "broker")
    require(compose("ps", "-aq", "--status", "exited", "broker") == broker, "private broker stopped")


def verify_release(fault, status):
    if fault == "forward":
        require(status == "accepted", "missing receipt after restart")
    else:
        require(status == "pending", "premature release at publisher PUBACK")


def interrupt(sender, endpoint, live, db):
    with process(PSQL, dict(db, PGAPPNAME="gate")) as gate, sender.start("publish") as child:
        gate.stdin.write(b"BEGIN; LOCK ingestion.canrover_application_work IN SHARE MODE; SELECT 1;\n")
        expect_line(gate.stdout, b"1")
        with endpoint.connect() as (peer, broker):
            sender.verify("pending")
            relay_boot(peer, broker, endpoint.version)
            ack = read(broker)
            puback(broker, 2, packet=ack)
            send(peer, *ack)
            blocked_by(db, "fms-qualification", "gate", "relation")
            pid = sql(db, WAITER)
            require(pid.isdigit(), "only one blocked boot transaction")
            require(sql(db, f"SELECT pg_terminate_backend(pid, 1000) FROM ({WAITER}) w WHERE pid = {pid}") == "t",
                    "interrupt blocked application insert")
            require(live.wait(timeout=10) == 3, "subscriber reports database unavailable")
            no_receipt(broker)
            require(sql(db, COUNTS) == "0|0|0|0"
                    and sql(db, "SELECT count(*) FROM ingestion.canrover_outcomes") == "0",
                    "rollback without custody")
        verify_release("interrupted", sender.result(child, "accepted"))


def quarantines(db):
    require(sql(db, """SELECT (SELECT count(*) FROM ingestion.canrover_quarantine),
                              (SELECT count(*) FROM ingestion.canrover_operator_alerts),
                              (SELECT count(*) FROM ingestion.canrover_outcomes)""") == "2|2|2",
            "two quarantines, two alerts and two original outcomes")
    return sql(db, QUARANTINE)


def recovered(peer, version, db, first):
    normal = recovery(BOOT["identity"], bytes.fromhex(BOOT["digest_input_hex"]))
    stored = bytes.fromhex(STORED["recovery"]["recovery_cbor_hex"])
    conflict = dict(BOOT["record"], m=851)
    payload = cbor(conflict)
    identity, stable = publication(conflict, payload)
    digest = sha256(stable).digest()[:16]
    for topic, wire, expected in (
            ("recover", normal, receipt([entry(BOOT, "accepted")])),
            ("recover", stored, bytes.fromhex(STORED["receipt"]["receipt_cbor_hex"])),
            ("evt", payload, receipt([[*identity, "quarantined", digest]]))):
        publish(peer, topic, wire)
        number = receipt_number(read(peer[0]), version, ACK, expected)
        send(peer[0], 0x40, number)
        history(db, first)
    until(db, SETTLED + " AND outcome = 'quarantined'", "quarantined")
    rows = quarantines(db)
    require(rows == f"stored|{stored.hex()}|{STORED['receipt_digest_hex']}|quarantined|pending\n"
            f"conflict|{payload.hex()}|{digest.hex()}|accepted|pending", "quarantine with original winner")
    no_receipt(peer[0])
    return rows


def deny_boot(assignment, peer, live):
    assignment.retire()
    db = assignment.db
    with process(PSQL, dict(db, PGAPPNAME="retired-route")) as gate:
        gate.stdin.write(b"BEGIN; LOCK ingestion.protocol_route_heads IN ACCESS EXCLUSIVE MODE; SELECT 1;\n")
        expect_line(gate.stdout, b"1")
        publish(peer, "evt", bytes.fromhex(BOOT["publish_cbor_hex"]))
        until(db, """SELECT count(*) FROM pg_stat_activity w
            JOIN pg_locks l ON w.pid = l.pid
            JOIN pg_stat_activity b ON b.pid = ANY(pg_blocking_pids(w.pid))
            WHERE w.datname = current_database() AND w.application_name = 'fms-qualification'
              AND b.application_name = 'retired-route' AND l.mode = 'AccessShareLock' AND NOT l.granted
              AND l.relation = 'ingestion.protocol_route_heads'::regclass""", "1")
        release(gate)
    require(live.wait(timeout=10) == 1, "retired route rejected")
    no_receipt(peer[0])


def exercise(cli, assignment):
    endpoint, db = assignment.endpoint, assignment.db
    sender = BootSender(cli, assignment.state, endpoint.lab, endpoint.version, endpoint.listener.getsockname()[1])
    with assignment.subscriber(expect_rejection=True) as live:
        until(db, ADAPTER, "1|subscribed")
        interrupt(sender, endpoint, live, db)
    assignment.compose("stop", "broker")
    assignment.compose("up", "-d", "--wait", "broker")
    audit(endpoint.lab)
    with endpoint.publisher() as peer, assignment.subscriber():
        until(db, ADAPTER, "2|subscribed")
        send(peer[0], 0x40, check_receipt(read(peer[0]), endpoint.version))
        first = history(db, None)
        sender.verify("pending")
        until(db, SETTLED, "accepted")
        no_receipt(peer[0])
    with assignment.subscriber(expect_rejection=True) as live:
        until(db, ADAPTER, "3|subscribed")
        for fault in ("drop", "wrong-digest", "forward"):
            status, _ = exchange(sender, endpoint, db, first, fault)
            verify_release(fault, status)
        with endpoint.publisher() as peer:
            quarantine = recovered(peer, endpoint.version, db, first)
            deny_boot(assignment, peer, live)
    history(db, first)
    require(quarantines(db) == quarantine, "unchanged quarantine after denial")
    assignment.denied_restart()
    require(sql(db, PENDING) == "1|1|0", "preserved work after revocation")
    assignment.drain()
    require(sql(db, PENDING) == "1|0|1", "one completion after revocation")
    history(db, first)
    require(quarantines(db) == quarantine, "unchanged quarantine after drain")
