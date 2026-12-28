from dataclasses import dataclass
import json

from canrover import PROFILE, cbor
from fms import DEVICE
from ingest import no_receipt, require, sql, until
from normaliser import BASE, receive


@dataclass(frozen=True)
class Schedule:
    events: tuple[tuple[int, int], ...]
    telemetry: tuple[tuple[int, int], ...]
    receipts: int
    final_boot: int
    next_event: int
    next_telemetry: int
    snapshots: int


BATTERY = Schedule(events=((412, 1129), (412, 1130)), telemetry=((412, 17101), (412, 17102), (412, 17103)),
                   receipts=5, final_boot=412, next_event=1131, next_telemetry=17104, snapshots=3)
CASES = {
    "live-first": BATTERY,
    "history-first": BATTERY,
    "offline-application": Schedule(
        events=((412, 1129), (412, 1130), (412, 1131), (412, 1132)), telemetry=((412, 17191), (412, 17192)),
        receipts=6, final_boot=412, next_event=1133, next_telemetry=17193, snapshots=5),
    "journal-replay": Schedule(
        events=((411, 1128), (412, 1129), (412, 1130), (413, 1131), (413, 1132)), telemetry=((411, 16950), (413, 0)),
        receipts=8, final_boot=413, next_event=1133, next_telemetry=1, snapshots=10),
}


def verify_sender(case, result, saved):
    require(result == dict(status="complete", accepted=case.receipts), "matching receipt count")
    require(saved == dict(version="canrover-qualification-v1", b=case.final_boot,
                          e=dict(next=case.next_event, rows=[]), t=dict(next=case.next_telemetry, rows=[])),
            "settled sender journal")


OBSERVATIONS = """SELECT boot, ring_sequence, decoded_revision, observation_count, count(output_index),
                         count(DISTINCT output_index)
                  FROM ingestion.decoded_message_results
                  JOIN ingestion.canrover_events USING (tenant_id, message_id)
                  LEFT JOIN ingestion.decoded_observations
                      USING (tenant_id, message_id, protocol_package_id, protocol_package_version, decoded_revision)
                  GROUP BY boot, ring_sequence, decoded_revision, observation_count
                  ORDER BY boot, ring_sequence"""


def verify_observations(case, counts):
    expected = []
    for boot, sequence in case.telemetry:
        if sequence != 17192:
            count = {17102: 21, 17103: 2}.get(sequence, 11)
            expected.append(f"{boot}|{sequence}|1|{count}|{count}|{count}")
    require(counts == "\n".join(expected), "one observation per non-null signal and frame")


SNAPSHOTS = """SELECT split_part(topic, '/', -1), encode(payload, 'hex')
               FROM ingestion.canrover_snapshots
               WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01' ORDER BY evidence_id"""


def verify_snapshots(name, saved):
    case = CASES[name]
    rows = saved.splitlines()
    boot, e, t = case.final_boot, case.next_event, case.next_telemetry
    metadata = dict(pv=[1, 0], mt="meta", did=DEVICE, b=boot,
                    dev=dict(type="canrover", prof="battery", fw="1.2.0+0", bl="0.2.0",
                             hw=dict(model="CANRover-H5", rev="proto1", hwid="canrover-h5e5-proto1")),
                    src=[dict(slot="a1", kind="battery", bus=0, tag="BAT-0451",
                              list=dict(name="example-battery", ver=1, hash="46834516",
                                        origin="template", crc="46834516"))],
                    caps=["tlm", "raw", "hist", "pos", "evt", "alm", "diag"],
                    lim=dict(maxp=960, inflight=1), enc="cbor", clk="auto")
    if case == BATTERY:
        metadata.update(tp=1798106410300)
    boots = (411, 412, 413) if name == "journal-replay" else (boot,)
    require([row for row in rows if row.startswith("meta|")] == [
        "meta|" + cbor(dict(metadata, b=b)).hex() for b in boots], "metadata and battery list per boot")
    up = {"journal-replay": 60, "offline-application": 1680}.get(name, 780)
    shutdown = dict(pv=[1, 0], mt="status", did=DEVICE, b=boot, cn=1, ev="shutdown", up=up,
                    hb=900, st="offline", why=[], q=dict(pct=0, e=[e, e], t=[t, t]), alm=[])
    if name != "journal-replay":
        shutdown.update(tp=1798105668000 + up * 1000)
    require(len(rows) == case.snapshots and rows[-1] == "status|" + cbor(shutdown).hex(),
            "retained shutdown and settled queue edges")


def battery_readings(name):
    batch = json.loads((PROFILE / "battery/tlm-battery-decoded.json").read_text())
    reference = batch["p"][0]
    samples = []
    for base, *values in reference["r"]:
        for i, value in enumerate(values):
            dt = base + (0, 0, 0, 0, 0, 2, 2, 2, 4, 4, 6)[i]
            samples.append([i, dt, value] + ([3] if value is None else []))
    batch["p"] = [dict(src="a1", cat="778f39368af46d84", s=samples)]
    if name == "history-first":
        batch["h"] = True
    change = dict(pv=[1, 0], mt="tlm", b=412, sq=17103, rev=1, t0=BASE + 11000,
                  tq=dict(src="gnss", age=1),
                  p=[dict(src="a1", cat="778f39368af46d84", s=[[10, 0, 2], [10, 6250, 3]])])
    return batch, change


def decoded(name, db, reader, store):
    case = CASES[name]
    outputs = {}
    for boot, sequence in case.telemetry:
        if sequence in (17102, 17103, 17192):
            continue
        batch = json.loads((PROFILE / "battery/tlm-battery-decoded-estimated.json").read_text())
        batch.update(b=boot, sq=sequence)
        if sequence == 17101:
            batch.update(t0=1798105686500, tq=dict(src="gnss", age=1))
        else:
            del batch["h"]
            received = sql(db, f"""SELECT received_at_ms FROM ingestion.accepted_messages
                JOIN ingestion.canrover_events USING (tenant_id, message_id)
                WHERE ring = 't' AND boot = {boot} AND ring_sequence = {sequence}""")
            batch["tq"]["hi"] = int(received)
        outputs[sequence] = batch
    if case == BATTERY:
        outputs[17102], outputs[17103] = battery_readings(name)
    order = [17102, 17101, 17103] if name == "live-first" else outputs
    for sequence in order:
        receive(reader, outputs[sequence], store)
    until(db, "SELECT count(*), sum(ordinal), sum(message_count) FROM ingestion.canrover_publications",
          "|".join([str(len(outputs))] * 3))
    no_receipt(reader)
    verify_observations(case, sql(db, OBSERVATIONS))
