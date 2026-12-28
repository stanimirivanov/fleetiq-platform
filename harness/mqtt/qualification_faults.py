from contextlib import contextmanager
from hashlib import sha256

from application import PENDING
from boot import BOOT, COUNTS, BootSender, check_receipt, exchange, history, relay_boot
from canrover import STORED, cbor, entry, publication, receipt, recovery
from fms import ACK, publish
from ingest import (PSQL, expect_line, no_receipt, process, puback, read, receipt_number, require,
                    run_quiet, send, sql, stop, until)
from normaliser import audit, blocked_by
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


@contextmanager
def subscriber(command, env, lab):
    with process(command, env, cwd=lab) as live:
        try:
            yield live
        finally:
            if live.poll() is None:
                stop(live)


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
    rows = sql(db, """SELECT reason, encode(payload, 'hex'), encode(digest, 'hex'), outcome, status
                      FROM ingestion.canrover_quarantine
                      JOIN ingestion.canrover_operator_alerts USING (tenant_id, delivery_id)
                      JOIN ingestion.canrover_outcomes USING (tenant_id, message_id)
                      ORDER BY delivery_id""")
    require(rows == f"stored|{stored.hex()}|{STORED['receipt_digest_hex']}|quarantined|pending\n"
            f"conflict|{payload.hex()}|{digest.hex()}|accepted|pending", "quarantine with original winner")
    no_receipt(peer[0])


def exercise(cli, binaries, state, endpoint, command, db, url, worker_url, compose):
    sender = BootSender(cli, state, endpoint.lab, endpoint.version, endpoint.listener.getsockname()[1])
    env = {"DATABASE_URL": url + "?application_name=fms-qualification"}
    with subscriber(command, env, endpoint.lab) as live:
        until(db, ADAPTER, "1|subscribed")
        interrupt(sender, endpoint, live, db)
    compose("stop", "broker")
    compose("up", "-d", "--wait", "broker")
    audit(endpoint.lab)
    with endpoint.publisher() as peer, subscriber(command, env, endpoint.lab) as live:
        until(db, ADAPTER, "2|subscribed")
        send(peer[0], 0x40, check_receipt(read(peer[0]), endpoint.version))
        first = history(db, None)
        sender.verify("pending")
        no_receipt(peer[0])
        stop(live)
    with subscriber(command, env, endpoint.lab) as live:
        until(db, ADAPTER, "3|subscribed")
        for fault in ("drop", "wrong-digest", "forward"):
            status, _ = exchange(sender, endpoint, db, first, fault)
            verify_release(fault, status)
        with endpoint.publisher() as peer:
            recovered(peer, endpoint.version, db, first)
            sql(db, RETIRE)
            publish(peer, "evt", bytes.fromhex(BOOT["publish_cbor_hex"]))
            require(live.wait(timeout=10) == 1, "retired route rejected")
            no_receipt(peer[0])
    history(db, first)
    with subscriber(command, env, endpoint.lab) as live:
        require(live.wait(timeout=10) == 1, "retired profile cannot resume")
    require(sql(db, PENDING) == "1|1|0", "preserved work after rollback")
    run_quiet("drain after retirement", [binaries / "examples/application_consumer"],
              env={"DATABASE_URL": worker_url}, timeout=30)
    require(sql(db, PENDING) == "1|0|1", "one completion after rollback")
