"""Opt-in real simulator → Mosquitto → platform qualification, synthetic data only."""
import hashlib
import http.client
import json
import os
import secrets
import socket
import ssl
import signal
import tempfile
import time
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))  # -I excludes even the script directory.
from ingest import (FRAME, OBSERVATION, PSQL, RECEIPT, REPLAY_WAITERS, UP, blocked, broker,
                    check_receipt, component, configure, connection,
                    database, expect_line, no_receipt, process, puback, publish, read, require,
                    send, sql, stop, subscribe, until)
from simulator import Sender, exchange, simulator


def http_port(child):
    # Let Linux allocate the port and identify the owned listener before sending a bearer token.
    proc = Path("/proc") / str(child.pid)
    deadline = time.monotonic() + 10
    while child.poll() is None and time.monotonic() < deadline:
        sockets = set()
        for fd in (proc / "fd").iterdir():
            try:
                sockets.add(os.readlink(fd))
            except FileNotFoundError:
                continue
        for line in (proc / "net/tcp").read_text().splitlines()[1:]:
            fields = line.split()
            if (fields[3] == "0A" and fields[1].startswith("0100007F:")
                    and f"socket:[{fields[9]}]" in sockets):
                return int(fields[1].split(":")[1], 16)
        time.sleep(0.02)
    raise SystemExit("MQTT drill failed: HTTP listener")


def inspect(server, db, url, event, received):
    sql(db, """INSERT INTO metadata.tenants (tenant_id) VALUES ('tenant-b');
               INSERT INTO identity.external_actor_identities (authority_id, subject, actor_id)
               VALUES ('workload', 'operator', 'operator-a');
               INSERT INTO identity.tenant_action_grants (tenant_id, actor_id, action)
               VALUES ('tenant-a', 'operator-a', 'protocol.manage'),
                      ('tenant-b', 'operator-a', 'metadata.manage');""")
    token = secrets.token_hex(32)
    env = dict(DATABASE_URL=url, FLEETIQ_BIND_ADDRESS="127.0.0.1:0", FLEETIQ_HTTP_BEARER_TOKEN=token,
               FLEETIQ_HTTP_IDENTITY_AUTHORITY="workload", FLEETIQ_HTTP_IDENTITY_SUBJECT="operator")
    with process([server, "serve", "--check-schema"], env) as api:
        port = http_port(api)
        for suffix in ("", "/mqtt"):
            for tenant, expected in (("tenant-b", 403), ("tenant-a", 200)):
                client = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
                try:
                    path = f"/api/v1/tenants/{tenant}/assets/asset-01/ingestion-diagnostics{suffix}"
                    client.request("GET", path, headers={"Authorization": "Bearer " + token})
                    response = client.getresponse()
                    body = json.loads(response.read(65536))
                    check_response(response.status, expected, response.getheader("Cache-Control"), body)
                finally:
                    client.close()
            if suffix:
                adapter = body["adapter"]
                require(body["mqtt_message_ids"] == [event["message_id"]] and adapter["fresh"] is True
                        and adapter["state"] == "subscribed" and adapter["observer"] == "adapter"
                        and adapter["scope"] == "subscriber_to_broker" and int(adapter["generation"]) >= 3,
                        "MQTT adapter evidence after restart")
                body = body["ingestion"]
            check_inspect(body, event, received)
        stop(api)
    print("Inspect and MQTT diagnostics verified, both cross-tenant requests forbidden")


def check_response(status, expected, cache, body):
    require(status == expected and cache == "no-store", "authorized Inspect and cross-tenant denial")
    if status == 403:
        require(body == dict(type="urn:fleetiq:problem:forbidden", title="Access denied", status=403),
                "closed forbidden problem")


def check_inspect(snapshot, event, received):
    package = dict(package_id="synthetic.mqtt-gateway", package_version="1")
    require(snapshot["frames"] == [dict(**package, message_id=event["message_id"],
                                       received_at_ms=received, processing="decoded", observation_count=1)]
            and snapshot["sources"] == [dict(**package, endpoint_id="gateway", signal_id="count")],
            "Inspect decoded observation")


ORIGIN = """SELECT tenant_id, message_id, encode(event_key, 'hex'), uplink, device_asset_id,
                   channel_id, route_revision, broker, principal, client_id, authority, identifier
            FROM ingestion.mqtt_origins"""
WORK = """SELECT tenant_id, message_id, session_id, sequence, octet_length(pre_state), status, generation
          FROM ingestion.replay_work"""


def history(db, event, received=None):
    identity = event["message_id"]
    row = sql(db, FRAME).split("|")
    require(row[:4] == ["tenant-a", "asset-01", identity, event["payload"]]
            and len(row) == 5 and row[4].isdigit(), "exact accepted message")
    require(sql(db, ORIGIN) == f"tenant-a|{identity}|{event['key']}|{UP}|asset-01|lab-a|1|"
            "broker-a|publisher-a|publisher-a|lab|gw01", "single commissioned origin")
    status = "pending|0" if received is None else "completed|1"
    require(sql(db, WORK) == f"tenant-a|{identity}|{identity}|1|0|{status}", "single replay")
    if received is not None:
        require(int(row[4]) == received and sql(db, OBSERVATION) ==
                f"tenant-a|{identity}|gateway|count|integer|-7|good|t|t", "immutable first receipt and count")
    return int(row[4])


def interrupt_database(db, client, live):
    blocked(db, client)
    # Only the single replay INSERT blocked in this fresh UUID database is eligible.
    waiter = REPLAY_WAITERS.replace("count(*)", "pid") + """
        AND mode = 'RowExclusiveLock' AND pid IN
            (SELECT pid FROM pg_stat_activity WHERE datname = current_database() AND usename = current_user)"""
    original = sql(db, waiter)
    require(original.isdigit(), "single replay backend")
    terminate = f"SELECT pg_terminate_backend(pid, 1000) FROM ({waiter}) AS waiting WHERE pid = {original}"
    require(sql(db, terminate) == "t", "interrupt PostgreSQL before commit")
    no_receipt(client)
    require(not sql(db, FRAME) and not sql(db, ORIGIN), "interrupted transaction rolled back")
    expect_line(live.stderr, b"MQTT unavailable, retrying")
    expect_line(live.stderr, b"MQTT subscription ready")
    blocked(db, client)
    # Observe rollback only after redelivery is already waiting on the gate.
    replacement = sql(db, waiter)
    until(db, f"SELECT count(*) FROM pg_stat_activity WHERE pid = {original}", "0", timeout=3)
    require(replacement.isdigit() and replacement != original and sql(db, waiter) == replacement,
            "redelivery still blocked on a different backend")


def deny_anonymous(lab, host):
    tls = ssl.create_default_context(cafile=str(lab / "ca.crt"))
    tls.minimum_version = ssl.TLSVersion.TLSv1_3
    with socket.create_connection((host, 8883), timeout=5) as raw:
        try:
            with tls.wrap_socket(raw, server_hostname=host) as client:
                # The TLS 1.3 server alert can arrive after the local handshake returns.
                client.recv(1)
        except ssl.SSLError as error:
            require(error.reason == "TLSV13_ALERT_CERTIFICATE_REQUIRED", "explicit client certificate denial")
            return
    raise SystemExit("MQTT drill failed: broker did not require a certificate")


def exercise(cli, lab, state, binaries, db, url, host, config, listener, version, vectors, omit_replay):
    server = binaries / "fleetiq-server"
    env = dict(DATABASE_URL=url, FLEETIQ_MQTT_CONFIG=config)
    event = vectors["events"]["A"]
    deny_anonymous(lab, host)
    sender = Sender(cli, state, lab, version, listener.getsockname()[1])
    with process([server, "ingest-mqtt"], env) as live, process(PSQL, db) as gate:
        expect_line(live.stderr, b"MQTT subscription ready")
        gate.stdin.write(b"BEGIN; LOCK ingestion.replay_work IN SHARE MODE; SELECT 1;\n")
        expect_line(gate.stdout, b"1")
        with sender.start("publish") as child:
            with exchange(listener, lab, host, version, event, 1) as (_, client):
                sender.verify(event, 1, True, "none")
                interrupt_database(db, client, live)
                gate.stdin.write(b"COMMIT;\n")
                gate.stdin.close()
                require(gate.wait(timeout=5) == 0, "release replay gate")
                check_receipt(read(client), version, event)
                received = history(db, event)
                stop(live)
                sender.verify(event, 1, True, "none")
            sender.interrupt(child, event, 1)
    print(version, "PostgreSQL rollback, redelivery, withheld receipt and pending restart passed")

    with process([server, "ingest-mqtt"], env) as live:
        expect_line(live.stderr, b"MQTT subscription ready")
        if omit_replay:
            inspect(server, db, url, event, received)
            raise SystemExit("MQTT negative control missed absent replay")
        with process([server, "replay-worker"], {"DATABASE_URL": url}) as worker:
            until(db, WORK, f"tenant-a|{event['message_id']}|{event['message_id']}|1|0|completed|1")
            stop(worker)
        history(db, event, received)
        for attempt, fault in enumerate(("wrong-key", "wrong-digest", None), 2):
            with sender.start("resume") as child:
                with exchange(listener, lab, host, version, event, attempt) as (peer, client):
                    packet = read(client)
                    number = check_receipt(packet, version, event)
                    sender.verify(event, attempt, True, "none")
                    if fault:
                        substitution = bytes.fromhex(vectors["substitutions"][fault]["payload"])
                        send(peer, packet[0], packet[1][:-50] + substitution)
                        require(peer.recv(1) == b"", "wrong receipt acknowledged")
                    else:
                        send(peer, *packet)
                        require(read(peer) == (0x40, number), "gateway receipt PUBACK")
                        send(client, 0x40, number)
                if fault:
                    sender.interrupt(child, event, attempt)
                else:
                    sender.result(child, "complete", attempt, "accepted")
                    sender.verify(event, attempt, False, "accepted")
            history(db, event, received)
        print(version, "wrong key and digest rejected, matching receipt cleared attempt four")
        inspect(server, db, url, event, received)
        with connection(lab, host, "publisher-a") as client:
            subscribe(client)
            publish(client, 2, event, vectors["foreign_uplink"])
            puback(client, 2, denied=True)
            publish(client, 3, {"payload": event["matching_receipt"]}, RECEIPT)
            puback(client, 3, denied=True)
            no_receipt(client)
            publish(client, 4, vectors["events"]["B"])
            puback(client, 4)
            expect_line(live.stderr, b"MQTT acceptance denied")
            require(live.wait(timeout=10) == 1, "conflict isolation")
            no_receipt(client)
            history(db, event, received)
        print(version, "foreign topic and forged receipt denied, conflict isolated, original history intact")


def main():
    required = ("FLEETIQ_SIMULATOR", "FLEETIQ_DEPLOY", "DATABASE_URL")
    require(len(sys.argv) >= 2 and sys.argv[2:] in ([], ["--omit-replay"])
            and os.getuid() and all(os.environ.get(key) for key in required), "check prerequisites")
    os.umask(0o077)
    binaries = Path(sys.argv[1]).resolve(strict=True)
    vectors = json.loads(Path("contracts/mqtt/v1/examples.json").read_text())
    with simulator() as cli:
        for version in ("3.1.1", "5.0"):
            with (tempfile.TemporaryDirectory(dir="/dev/shm", prefix="mqtt-interop-") as directory,
                  tempfile.TemporaryDirectory(dir="/var/tmp", prefix="mqtt-spool-") as state,
                  socket.create_server(("127.0.0.1", 0), backlog=1) as listener):
                lab = Path(directory)
                listener.settimeout(15)
                artifact = component(lab, binaries)
                with database(binaries, artifact) as (db, url), broker(lab, simulator=True) as host:
                    config = configure(lab, host, hashlib.sha256(artifact).hexdigest(), principal="publisher-a")
                    exercise(cli, lab, Path(state).resolve(), binaries, db, url, host, config,
                             listener, version, vectors, bool(sys.argv[2:]))
            print(version, "cleanup passed")


def terminate(_signum, _frame):
    raise SystemExit("MQTT interoperability interrupted")


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminate)
    try:
        main()
    except Exception as error:
        raise SystemExit(f"MQTT interoperability incomplete ({type(error).__name__})") from None
    print("Both MQTT simulator versions and cleanup passed")
