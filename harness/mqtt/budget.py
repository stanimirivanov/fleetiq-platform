from contextlib import contextmanager
from dataclasses import dataclass, field as dataclass_field
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from application import PENDING, isolated_database
from boot import BOOT, Endpoint, terminate
from canrover import PROFILE, RECORDS, STORED, cbor, entry, publication, receipt, typed_record
from fms import ACK, DEVICE, admission, publish
from ingest import (PSQL, component, expect_line, field, laboratory, no_receipt, process,
                    read, receipt_number, require, send, sql, until)
from normaliser import audit, configure_output, consumer, receive, release
from qualification_faults import Assignment, WAITER, fence
from qualification_inspect import commission
from qualify import CaseFailure, attempt, manifest
from state import ADAPTER

BUDGET = 120
OFFER_INTERVAL_S = 0.15
Key = tuple[str, int, int]


@dataclass(frozen=True)
class Record:
    key: Key
    topic: str
    payload: bytes
    stable: bytes
    outcome: str
    work: int
    observations: int

    @property
    def reply(self):
        return receipt([[*self.key, self.outcome, sha256(self.stable).digest()[:16]]])


@dataclass(frozen=True)
class Observation:
    outcome: str
    stable: bytes
    work: int
    observations: int


@dataclass
class Progress:
    record: Record
    sends: list[float] = dataclass_field(default_factory=list)
    send_bytes: int = 0
    receipt_at: float | None = None
    receipt_bytes: int = 0
    broker_acks: int = 0
    custody: Observation | None = None


class Ledger:
    def __init__(self, records):
        self.rows = {record.key: Progress(record) for record in records}
        self.traffic = {"sent_bytes": 0, "received_bytes": 0}
        require(len(self.rows) == len(records), "unique workload keys")

    def sent(self, key, now, size):
        row = self.rows[key]
        require(row.receipt_at is None and len(row.sends) < 3, "bounded pending retry")
        row.sends.append(now)
        row.send_bytes += size

    def confirm(self, key, now, evidence, size):
        row = self.rows[key]
        require(row.receipt_at is None, "duplicate receipt release")
        require(row.sends and now >= row.sends[0], "receipt without publication")
        require(evidence == self.expected(row.record), "exact durable custody before receipt")
        row.receipt_at, row.receipt_bytes, row.custody = now, size, evidence

    @staticmethod
    def expected(record):
        return Observation(record.outcome, record.stable, record.work, record.observations)

    def reconcile(self, observations):
        require(observations == {key: self.expected(row.record) for key, row in self.rows.items()},
                "reconcile original custody and effects")
        require(all(row.receipt_at is not None for row in self.rows.values()), "reconcile outstanding rings")

    def advisory_timings(self, samples):
        observed = set()
        for key, outcome, latency in samples:
            require(key in self.rows and key not in observed, "unexpected host receipt sample")
            row = self.rows[key]
            require(row.custody is not None and row.custody.outcome == outcome and latency >= 0,
                    "host receipt sample disagrees with device evidence")
            observed.add(key)
        return dict(samples=[dict(ring=key[0], boot=key[1], sequence=key[2], outcome=outcome,
                                  latency_ms=latency) for key, outcome, latency in samples],
                    missing_confirmed=sum(row.receipt_at is not None for row in self.rows.values()) - len(samples))

    def report(self, now):
        rows = list(self.rows.values())
        first = min((row.sends[0] for row in rows if row.sends), default=now)
        confirmed = [row for row in rows if row.receipt_at is not None]
        misses = [row for row in rows if row.sends and
                  (row.receipt_at if row.receipt_at is not None else now) - row.sends[0] > BUDGET]
        return dict(confirmed=sum(row.record.outcome == "accepted" for row in confirmed),
                    quarantined=sum(row.record.outcome == "quarantined" for row in confirmed),
                    outstanding=len(rows) - len(confirmed), dropped=0,
                    deadline_misses=len(misses),
                    retry_amplification=sum(len(row.sends) for row in rows) / len(rows),
                    mqtt_traffic_after_connect=self.traffic,
                    receipt_payload_bytes=sum(len(row.record.reply) for row in confirmed),
                    receipt_mqtt_exchange_bytes=sum(row.receipt_bytes + 4 for row in confirmed),
                    records=[dict(ring=row.record.key[0], boot=row.record.key[1], sequence=row.record.key[2],
                                  attempts=len(row.sends), broker_pubacks=row.broker_acks,
                                  first_send_s=row.sends[0] - first if row.sends else None,
                                  last_send_s=row.sends[-1] - first if row.sends else None,
                                  acknowledgement_s=row.receipt_at - row.sends[0] if row.receipt_at is not None else None,
                                  outcome=row.custody.outcome if row.custody else "outstanding",
                                  work=row.custody.work if row.custody else None,
                                  observations=row.custody.observations if row.custody else None,
                                  publish_bytes=row.send_bytes, receipt_bytes=row.receipt_bytes) for row in rows])


def original(record, topic, work, observations):
    wire = cbor(typed_record(record))
    key, stable = publication(record, wire)
    return Record(tuple(key), topic, wire, stable, "accepted", work, observations)


def workload():
    history = RECORDS[0]["record"]
    event = dict(pv=[1, 1], mt="evt", b=412, sq=1130, m=1000, tq={"src": "none"},
                 k="sensor.future", src="a3", sev=2)
    quarantine = Record(tuple(STORED['identity']), "recover", bytes.fromhex(STORED['recovery']['recovery_cbor_hex']),
                        bytes.fromhex(STORED['digest_input_hex']), "quarantined", 0, 0)
    boot = original(BOOT["record"], "evt", 1, 0)
    require(boot.reply == receipt([entry(BOOT, "accepted")])
            and quarantine.reply == bytes.fromhex(STORED['receipt']['receipt_cbor_hex']), "pinned receipt vectors")
    return [boot, quarantine,
            *(original(dict(history, sq=16953 + n), "tlm/hist", 0, 11) for n in range(6)),
            original(event, "evt", 1, 0)]


CUSTODY = """SELECT ring, boot, ring_sequence, outcome, encode(stable_bytes, 'hex'),
                  (SELECT count(*) FROM ingestion.canrover_application_work w
                   WHERE (w.tenant_id, w.message_id) = (e.tenant_id, e.message_id)),
                  (SELECT count(*) FROM ingestion.decoded_observations d
                   WHERE (d.tenant_id, d.message_id) = (e.tenant_id, e.message_id))
             FROM ingestion.canrover_events e JOIN ingestion.accepted_messages m
                  USING (tenant_id, message_id, device_asset_id)
             UNION ALL
             SELECT ring, boot, ring_sequence, 'quarantined', encode(stable_bytes, 'hex'), 0, 0
             FROM ingestion.canrover_quarantine q JOIN ingestion.canrover_operator_alerts
                  USING (tenant_id, delivery_id)
             JOIN ingestion.canrover_outcomes o USING (tenant_id, message_id)
             WHERE o.outcome = 'quarantined'"""


def custody(db):
    observations = {}
    for line in sql(db, CUSTODY).splitlines():
        ring, boot, seq, outcome, stable, work, effects = line.split("|")
        key = ring, int(boot), int(seq)
        require(key not in observations, "duplicate durable disposition")
        observations[key] = Observation(outcome, bytes.fromhex(stable), int(work), int(effects))
    return observations


def packet_size(body):
    extra = 1 if body < 128 else 2 if body < 16384 else 3
    return 1 + extra + body


def send_record(peer, record, ledger):
    size = len(field(f"fms/v1/demo/dev/{DEVICE}/{record.topic}")) + 2 + len(peer[1]) + len(record.payload)
    ledger.sent(record.key, time.monotonic(), packet_size(size))
    publish(peer, record.topic, record.payload)
    ledger.rows[record.key].broker_acks += 1


def accept_record(peer, record, ledger, db, version):
    raw = read(peer[0])
    at = time.monotonic()
    number = receipt_number(raw, version, ACK, record.reply)
    ledger.confirm(record.key, at, custody(db).get(record.key), packet_size(len(raw[1])))
    send(peer[0], 0x40, number)


def decoded(reader, db, record, store):
    if record.topic != "tlm/hist":
        return
    _, boot, seq = record.key
    expected = json.loads((PROFILE / "battery/tlm-battery-decoded-estimated.json").read_text())
    expected.update(b=boot, sq=seq)
    expected['tq']['hi'] = int(sql(db, f"""SELECT received_at_ms FROM ingestion.accepted_messages
        JOIN ingestion.canrover_events USING (tenant_id, message_id)
        WHERE ring='t' AND boot={boot} AND ring_sequence={seq}"""))
    receive(reader, expected, store)


def transfer(peer, record, ledger, db, version, reader, store):
    send_record(peer, record, ledger)
    accept_record(peer, record, ledger, db, version)
    decoded(reader, db, record, store)
    time.sleep(OFFER_INTERVAL_S)


class WireSocket:
    def __init__(self, client, traffic):
        self.client, self.traffic = client, traffic

    def sendall(self, data):
        self.client.sendall(data)
        self.traffic['sent_bytes'] += len(data)

    def recv(self, size):
        data = self.client.recv(size)
        self.traffic['received_bytes'] += len(data)
        return data


@contextmanager
def publisher(endpoint, ledger):
    with endpoint.publisher() as (client, props):
        yield WireSocket(client, ledger.traffic), props


def broker_memory(compose):
    return rss(compose("exec", "-T", "broker", "cat", "/proc/1/status"))


def rss(status):
    data = {key: int(value.strip().split()[0]) for line in status.splitlines()
            for key, _, value in [line.partition(":")] if key in ("VmRSS", "VmHWM")}
    require(set(data) == {"VmRSS", "VmHWM"}, "resident memory sample")
    return data


def sizes(db):
    value = sql(db, """SELECT pg_database_size(current_database()),
        pg_total_relation_size('ingestion.canrover_outbox'),
        coalesce((SELECT sum(pg_column_size(body)) FROM ingestion.canrover_outbox), 0),
        (SELECT count(*) FROM ingestion.canrover_outbox),
        (SELECT count(*) FROM ingestion.canrover_receipt_timings),
        (SELECT max(latency_ms) FROM ingestion.canrover_receipt_timings)""")
    names = ("database_bytes", "outbox_relation_bytes", "outbox_body_bytes", "outbox_rows",
             "host_receipts", "host_max_receipt_ms")
    return dict(zip(names, (int(item) if item else None for item in value.split("|")), strict=True))


def stalled(assignment, peer, record, ledger, report):
    db = assignment.db
    with process(PSQL, dict(db, PGAPPNAME="budget-gate")) as gate:
        gate.stdin.write(b"BEGIN; LOCK ingestion.canrover_application_work IN SHARE MODE; SELECT 1;\n")
        expect_line(gate.stdout, b"1")
        started = time.monotonic()
        send_record(peer, record, ledger)
        until(db, "SELECT count(*) FROM (" + WAITER + ") w", "1", timeout=3)
        no_receipt(peer[0])
        require(not custody(db), "no durable custody during PostgreSQL stall")
        release(gate)
        report['postgres_stall_s'] = time.monotonic() - started
    accept_record(peer, record, ledger, db, assignment.endpoint.version)


def last_receipt_observed(db, record):
    ring, boot, seq = record.key
    until(db, f"""SELECT outcome FROM ingestion.canrover_receipt_timings
                  WHERE ring='{ring}' AND boot={boot} AND ring_sequence={seq}""", record.outcome)


def settle_publications(db):
    until(db, """SELECT count(*), sum(ordinal), sum(message_count)
        FROM ingestion.canrover_publications""", "6|6|6")


def exercise(assignment, ledger, impaired, report, reader):
    endpoint, db = assignment.endpoint, assignment.db
    store = assignment.state / "outputs.db"
    records = [row.record for row in ledger.rows.values()]
    boot, quarantine, *tail = records
    telemetry, event = tail[:6], tail[6]
    audit(endpoint.lab)
    commission(db)
    report['before'] = sizes(db)
    report['broker_memory_before_kib'] = broker_memory(assignment.compose)
    start = time.monotonic()
    if impaired:
        with assignment.subscriber() as live, publisher(endpoint, ledger) as peer:
            until(db, ADAPTER, "1|subscribed")
            stalled(assignment, peer, boot, ledger, report)
            transfer(peer, quarantine, ledger, db, endpoint.version, reader, store)
            last_receipt_observed(db, quarantine)
            no_receipt(peer[0])
            report['subscriber_memory_kib'] = rss(Path(f"/proc/{live.pid}/status").read_text())
        require(live.returncode == 0 and sql(db, ADAPTER) == "1|disconnected", "offline subscriber for queue fill")
        with publisher(endpoint, ledger) as peer:
            for record in telemetry:
                send_record(peer, record, ledger)
            no_receipt(peer[0])
            require(set(custody(db)) == {boot.key, quarantine.key}, "offline broker PUBACK is not custody")
        report['broker_memory_queued_kib'] = broker_memory(assignment.compose)
        recovered = time.monotonic()
        with publisher(endpoint, ledger) as peer, assignment.subscriber() as live:
            until(db, ADAPTER, "2|subscribed")
            for record in telemetry[:2]:
                accept_record(peer, record, ledger, db, endpoint.version)
                decoded(reader, db, record, store)
            no_receipt(peer[0])
            require(set(custody(db)) == {boot.key, quarantine.key, *(record.key for record in telemetry[:2])},
                    "finite broker queue applied exactly two originals")
            report['broker_queued'] = 2
            report['broker_overflow_unconfirmed'] = 4
            transfer(peer, event, ledger, db, endpoint.version, reader, store)
            report['telemetry_pending_at_event_receipt'] = sum(ledger.rows[r.key].receipt_at is None for r in telemetry)
            for record in telemetry[2:]:
                transfer(peer, record, ledger, db, endpoint.version, reader, store)
            settle_publications(db)
            last_receipt_observed(db, telemetry[-1])
            no_receipt(peer[0])
        require(live.returncode == 0 and sql(db, ADAPTER) == "2|disconnected", "recovery subscriber fenced")
        report['recovery_s'] = time.monotonic() - recovered
    else:
        with assignment.subscriber() as live, publisher(endpoint, ledger) as peer:
            until(db, ADAPTER, "1|subscribed")
            for record in records:
                transfer(peer, record, ledger, db, endpoint.version, reader, store)
            settle_publications(db)
            last_receipt_observed(db, records[-1])
            no_receipt(peer[0])
            report['subscriber_memory_kib'] = rss(Path(f"/proc/{live.pid}/status").read_text())
        require(live.returncode == 0 and sql(db, ADAPTER) == "1|disconnected", "normal subscriber fenced")
    no_receipt(reader)
    duration = time.monotonic() - start
    report['duration_s'] = duration
    report['settled_records_per_s'] = len(records) / duration
    report['broker_memory_after_kib'] = broker_memory(assignment.compose)
    ledger.reconcile(custody(db))
    require(sql(db, PENDING) == "2|2|0", "two unique pending event effects")
    require(sql(db, """SELECT count(*), coalesce(sum(message_count), 0)
        FROM ingestion.canrover_normalisations""") == "6|6", "six original normalisations")
    require(sql(db, "SELECT count(*) FROM ingestion.canrover_outbox") == "6", "six unique outbox effects")
    require(sql(db, """SELECT count(*), count(*) FILTER (WHERE observation_count=11)
        FROM ingestion.decoded_message_results""") == "6|6", "one revision per original telemetry")
    require(sql(db, "SELECT count(*) FROM ingestion.canrover_operator_alerts") == "1", "one quarantine alert")
    timings = []
    for line in sql(db, """SELECT ring, boot, ring_sequence, outcome, latency_ms
                           FROM ingestion.canrover_receipt_timings ORDER BY observation_id""").splitlines():
        ring, boot, sequence, outcome, latency = line.split("|")
        timings.append(((ring, int(boot), int(sequence)), outcome, int(latency)))
    report['host_timing'] = ledger.advisory_timings(timings)
    report['before_drain'] = sizes(db)


def rollback(assignment, ledger, report):
    db = assignment.db
    fence(assignment.compose)
    assignment.retire()
    assignment.denied_restart()
    for _ in range(2):
        assignment.drain()
        require(sql(db, PENDING) == "2|0|2", "two unique completed event effects")
        ledger.reconcile(custody(db))
        require(sql(db, """SELECT event_key FROM ingestion.canrover_application_results
          JOIN ingestion.canrover_application_inputs USING (tenant_id, message_id)
          ORDER BY boot, ring_sequence""") == "device.boot\nsensor.future", "two exact application results")
    report['after_drain'] = sizes(db)
    require(ledger.report(time.monotonic())['deadline_misses'] == 0, "120-second device receipt budget")


def run(binaries, version, impaired):
    ledger = Ledger(workload())
    report = dict(version=version, scenario="impaired" if impaired else "normal", queue_limit=2)
    try:
        with (tempfile.TemporaryDirectory(dir="/dev/shm", prefix="fms-budget-") as directory,
              tempfile.TemporaryDirectory(dir="/var/tmp", prefix="fms-budget-state-") as state,
              socket.create_server(("127.0.0.1", 0), backlog=1) as listener):
            lab, state = Path(directory), Path(state)
            artifact = component(lab, binaries, canrover=True, guest_dir="target/telemetry-guest")
            (lab / "digest").write_bytes(sha256(artifact).digest())
            report['component_sha256'] = sha256(artifact).hexdigest()
            with (isolated_database(binaries, artifact) as (db, url, worker_url),
                  laboratory(lab, DEVICE, localhost=True, consumer=True) as (host, compose)):
                configure_output(lab)
                config = lab / "mosquitto.conf"
                contents = config.read_text()
                require(contents.splitlines().count("max_queued_messages 32") == 1, "queue fixture")
                config.write_text(contents.replace("max_queued_messages 32", "max_queued_messages 2"))
                for source in (binaries / "examples/boot_subscriber", binaries / "fleetiq-protocol-live"):
                    shutil.copy(source, state / source.name)
                (lab / "session").mkdir()
                compose("up", "-d", "--wait", "broker")
                admission(lab, host)
                assignment = Assignment(Endpoint(lab, host, version, listener), binaries, state,
                                        db, url, worker_url, compose)
                try:
                    with attempt():
                        with consumer(lab, host) as reader:
                            exercise(assignment, ledger, impaired, report, reader)
                        rollback(assignment, ledger, report)
                except CaseFailure as error:
                    report['status'], report['check'] = error.args
                else:
                    report['status'] = 'passed'
    except BaseException:
        print(json.dumps(dict(report, **ledger.report(time.monotonic()), status='incomplete',
                              cleanup='unconfirmed')), flush=True)
        raise
    report.update(ledger.report(time.monotonic()), cleanup='passed')
    print(json.dumps(report), flush=True)
    return report['status']


def main():
    require(len(sys.argv) == 3 and sys.argv[2] in ('3.1.1', '5.0') and os.getuid()
            and all(os.environ.get(key) for key in ('FLEETIQ_DEPLOY', 'DATABASE_URL')),
            "budget prerequisites: staged binaries and one MQTT version")
    binaries = Path(sys.argv[1]).resolve(strict=True)
    os.umask(0o077)
    before = manifest(binaries)
    print(json.dumps(before), flush=True)
    results = [run(binaries, sys.argv[2], impaired) for impaired in (False, True)]
    require(manifest(binaries) == before, "platform source or supplied builds changed")
    require(results == ['passed', 'passed'], "recovery budget case failure")


if __name__ == '__main__':
    signal.signal(signal.SIGTERM, terminate)
    try:
        main()
    except Exception as error:
        raise SystemExit(f"CANRover budget incomplete ({type(error).__name__})") from None
