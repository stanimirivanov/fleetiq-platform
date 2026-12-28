import http.client
import json
from pathlib import Path
import secrets

from canrover import RECORDS, cbor, typed_record
from ingest import process, require, sql, stop, until
from interop import check_response, http_port
from qualification_profile import BATTERY, CASES

BINDINGS = Path("crates/server/src/mqtt_ingestion/canrover/tests/telemetry/inspect.sql")
T6 = next(record for record in RECORDS if record["name"] == "T6-position")
DIAGNOSTICS = "asset-01/ingestion-diagnostics/canrover"
HISTORY = "history?start_at_ms=1798106400000&end_at_ms=1798106405001"


def commission(db):
    sql(db, """BEGIN; INSERT INTO metadata.tenants (tenant_id) VALUES ('tenant-b');
               INSERT INTO identity.tenant_action_grants (tenant_id, actor_id, action)
               VALUES ('tenant-a', 'operator-a', 'protocol.manage');"""
        + BINDINGS.read_text().replace("'device-a'", "'asset-01'") + "COMMIT;")


def verify_voltage(asset, binding, index, at, winner, received, current, history):
    items = current.get("items", [])
    require(len(items) == 1 and "change" in items[0], "Inspect current voltage")
    change = items[0]["change"]
    require(history.get("changes") == [change] and history["next_after"] is None,
            "Inspect exact voltage history")
    expected = dict(tenant_id="tenant-a", asset_id=asset, property_id="voltage", property_version=1,
                    binding_id=binding, binding_revision="1", quality="good", source_unit="V",
                    event_time_basis="device_recorded", event_at_ms=at, first_resolution_effective_at_ms=at,
                    value=dict(kind="decimal", value="51.1200"),
                    source=dict(message_id=winner, protocol_package_id="canrover.fms",
                                protocol_package_version="1", output_index=index, device_asset_id="asset-01",
                                endpoint_id="a1", signal_id="battery.voltage",
                                device_recorded_at_ms=at, received_at_ms=received))
    require(all(change.get(key) == value for key, value in expected.items()), "Inspect voltage attribution")


def read(port, token, resource):
    for tenant, expected in (("tenant-b", 403), ("tenant-a", 200)):
        client = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
        try:
            path = f"/api/v1/tenants/{tenant}/assets/{resource}"
            client.request("GET", path, headers={"Authorization": "Bearer " + token})
            response = client.getresponse()
            body = json.loads(response.read(65536))
            check_response(response.status, expected, response.getheader("Cache-Control"), body)
        finally:
            client.close()
    return body


def diagnostics(name, body):
    case = CASES[name]
    records = body["records"]
    expected = [("e", *event) for event in case.events] + [("t", *batch) for batch in case.telemetry]
    actual = []
    for item in records["items"]:
        record = item["record"]
        key = record["ring"], record["boot"], record["sequence"]
        actual.append(key)
        application = "completed" if key[0] == "e" or key[2] == 17192 else None
        require(item["outcome"] == "accepted" and item["recovery"] is False
                and item["application"] == application and item["qos"] == int(not (name == "live-first" and key[2] == 17102)),
                "Inspect custody and completed work")
        if key == ("e", 412, 1130) and name == "journal-replay":
            require(item["drop"] == dict(ring="t", first=16951, last=16951, records=1, stuck=0),
                    "Inspect actual drop at T16951")
    require(sorted(actual) == sorted(expected) and records["truncated"] is False
            and records["missing_events"] == 0 and body["quarantines"] == dict(items=[], truncated=False)
            and body["status"]["advanced"] is True and body["outbox_head"] is None
            and body["adapter"]["state"] == "disconnected" and body["telemetry_freshness"] == "not_observed",
            "Inspect originals, status and drained outbox")


def voltage_origin(db, live):
    original = typed_record(T6["record"])
    if not live:
        original["h"] = True
    row = sql(db, """SELECT message_id, received_at_ms, encode(payload, 'hex'), encode(stable_bytes, 'hex'),
                            qos, history, route_revision
                     FROM ingestion.accepted_messages JOIN ingestion.canrover_events
                         USING (tenant_id, device_asset_id, message_id)
                     WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01' AND ring = 't'
                       AND boot = 412 AND ring_sequence = 17102""")
    winner, received, *proof = row.split("|")
    require(proof == [cbor(original).hex(), T6["digest_input_hex"], "0" if live else "1",
                      "f" if live else "t", "1"], "first T17102 publication and stable bytes")
    return winner, received


def inspect(name, server, db, url):
    battery = CASES[name] == BATTERY
    if battery:
        winner, received = voltage_origin(db, name == "live-first")
        with process([server, "semantic-worker"], {"DATABASE_URL": url}) as worker:
            until(db, """SELECT count(*), count(*) FILTER (WHERE status IN ('completed','unresolved'))
                         FROM history.semantic_work""", "34|34", timeout=30)
            stop(worker)
        with process([server, "project-current"], {"DATABASE_URL": url}) as worker:
            until(db, "SELECT count(*) FROM projection.pending_changes", "0", timeout=30)
            stop(worker)
    token = secrets.token_hex(32)
    env = dict(DATABASE_URL=url, FLEETIQ_BIND_ADDRESS="127.0.0.1:0", FLEETIQ_HTTP_BEARER_TOKEN=token,
               FLEETIQ_HTTP_IDENTITY_AUTHORITY="workload", FLEETIQ_HTTP_IDENTITY_SUBJECT="operator")
    with process([server, "serve", "--check-schema"], env) as api:
        port = http_port(api)
        diagnostics(name, read(port, token, DIAGNOSTICS))
        if battery:
            for asset, binding, index, at in (("original", "first", 1, "1798106400000"),
                                               ("replacement", "next", 12, "1798106405000")):
                path = f"{asset}/properties/voltage/versions/1/"
                verify_voltage(asset, binding, index, at, winner, received,
                               read(port, token, path + "current"), read(port, token, path + HISTORY))
        stop(api)
