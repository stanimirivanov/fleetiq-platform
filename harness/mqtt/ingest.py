"""Opt-in MQTT v1 acceptance and replay drill. Run only on a disposable Linux host."""
from contextlib import contextmanager
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import select
import socket
import ssl
import subprocess
import sys
import tempfile
import time
from urllib.parse import unquote, urlsplit
import uuid

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))  # -I excludes even the script directory.
from run import REVISION, issue, run_quiet

UP = "fiq/v1/t/ta/c/ca/d/da/g/g1/up"
RECEIPT = "fiq/v1/t/ta/c/ca/d/da/g/g1/receipt"
WAITERS = """SELECT count(*) FROM pg_locks
             WHERE database = (SELECT oid FROM pg_database WHERE datname = current_database())
                 AND relation = '{}'::regclass
                 AND NOT granted"""
SCHEMA_WAITERS = WAITERS.format("public._sqlx_migrations")
REPLAY_WAITERS = WAITERS.format("ingestion.replay_work")
FRAME = """SELECT tenant_id, device_asset_id, message_id, encode(payload, 'hex'), received_at_ms
           FROM ingestion.accepted_messages"""
OBSERVATION = """SELECT tenant_id, message_id, endpoint_id, signal_id, value_kind,
                        value_integer, quality, source_unit IS NULL, device_recorded_at_ms IS NULL
                 FROM ingestion.decoded_observations"""
PSQL = ["psql", "-XqAtw", "-v", "ON_ERROR_STOP=1"]


def require(condition, label):
    if not condition:
        raise SystemExit("MQTT drill failed: " + label)


@contextmanager
def broker(lab, queue=None, *, simulator=False):
    gateway = "publisher-a" if simulator else "alpha"
    with laboratory(lab, gateway, localhost=simulator) as (address, compose):
        data = (lab / "mosquitto.conf").read_bytes()
        data = data.replace(b"max_packet_size 65536", b"max_packet_size 1024")
        if queue:
            count, size = queue
            for key, original, limit in (("max_queued_messages", 32, count),
                                         ("max_queued_bytes", 524288, size)):
                setting = f"{key} {original}".encode()
                require(data.splitlines().count(setting) == 1 and 0 < limit <= original, key)
                replacement = f"{key} {limit}".encode()
                data = data.replace(setting, replacement)
                require(data.splitlines().count(replacement) == 1, "effective " + key)
        (lab / "mosquitto.conf").write_bytes(data)
        (lab / "acl").write_text(
            f"user {gateway}\ntopic write {UP}\ntopic read {RECEIPT}\n\n"
            f"user probe\ntopic read {UP}\ntopic write {RECEIPT}\n")
        compose("up", "-d", "--wait", "broker")
        yield (address, compose) if queue else address


@contextmanager
def laboratory(lab, gateway, *, localhost=False, consumer=False):
    """Start only the keeper. The caller owns the temporary broker profile."""
    for name in ("compose.yaml", "mosquitto.conf"):
        data = run_quiet("fixture", ["git", "--no-replace-objects", "-C", os.environ["FLEETIQ_DEPLOY"],
                                     "cat-file", "blob", f"{REVISION}:harness/mqtt/{name}"],
                         env={"PATH": os.environ["PATH"]}, stdout=subprocess.PIPE, timeout=10)
        (lab / name).write_bytes(data)

    with prepared_laboratory(lab, gateway, localhost=localhost, consumer=consumer) as running:
        yield running


@contextmanager
def prepared_laboratory(lab, gateway, *, localhost=False, consumer=False):
    """Run a local broker from the caller's trusted Compose and broker fixtures."""
    project = "mqtt-" + uuid.uuid4().hex
    env = dict(PATH=os.environ["PATH"], LAB_UID=str(os.getuid()),
               LAB_GID=str(os.getgid()), LAB_DIR=str(lab))

    def docker(*args):
        return run_quiet("Docker " + args[0], ["docker", "--host", "unix:///var/run/docker.sock", *args],
                         cwd=lab, env=env, text=True, stdout=subprocess.PIPE, timeout=120).strip()

    def compose(*args):
        return docker("compose", "--env-file", "/dev/null", "-p", project, "-f", "compose.yaml", *args)

    def empty():
        for args in (("ps", "-aq"), ("network", "ls", "-q"), ("volume", "ls", "-q")):
            require(not docker(*args, "--filter", "label=com.docker.compose.project=" + project),
                    "nonempty Compose project")

    require(docker("compose", "version", "--short").removeprefix("v") == "5.5.1", "Compose version")
    empty()
    try:
        compose("up", "-d", "keeper")
        address = str(ipaddress.IPv4Address(docker(
            "inspect", "--format", "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}",
            compose("ps", "-q", "keeper"))))
        # Python 3.13+ enforces strict X.509 CA key usage. Keep strict validation.
        profile = lab / "openssl.cnf"
        profile.write_text("[req]\ndistinguished_name=dn\nx509_extensions=ca\n[dn]\n[ca]\n"
                           "basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\n"
                           "subjectKeyIdentifier=hash\n")
        os.environ["OPENSSL_CONF"] = str(profile)
        issue(lab, address, gateway=gateway, localhost=localhost, consumer=consumer)
        yield address, compose
    finally:
        try:
            compose("down", "--volumes")
            empty()
        except BaseException:
            print("Check disposable project " + project, file=sys.stderr)
            raise


def sql(env, statement):
    return run_quiet("SQL", PSQL, input=statement, env=env, text=True,
                     stdout=subprocess.PIPE, timeout=30).strip()


@contextmanager
def database(binaries, artifact, *, canrover=False):
    url = urlsplit(os.environ["DATABASE_URL"])
    require(url.scheme in ("postgres", "postgresql") and url.hostname in ("127.0.0.1", "localhost")
            and url.username and not url.query and not url.fragment, "expected local PostgreSQL URL")
    env = dict(PATH=os.environ["PATH"], PGHOST=url.hostname, PGPORT=str(url.port or 5432),
               PGUSER=unquote(url.username), PGPASSWORD=unquote(url.password or ""), PGDATABASE="postgres")
    name = "mqtt_" + uuid.uuid4().hex
    database_url = url._replace(path="/" + name).geturl()
    try:
        sql(env, f"CREATE DATABASE {name} TEMPLATE template0;")
    except BaseException:
        # A lost response cannot establish ownership, even if CREATE committed.
        print("Check uncertain disposable database " + name, file=sys.stderr)
        raise
    try:
        db = dict(env, PGDATABASE=name)
        run_quiet("migrate", [binaries / "fleetiq-server", "migrate"], env={"DATABASE_URL": database_url},
                  stdout=subprocess.PIPE, timeout=60)
        package, kind, device = (("canrover.fms", "canrover", "CR1-000017") if canrover
                                 else ("synthetic.mqtt-gateway", "gateway", "gw01"))
        sql(db, f"\\set package {package}\n\\set kind {kind}\n\\set device {device}\n"
            + "\\set artifact " + artifact.hex() + "\n" + (HERE / "ingest.sql").read_text())
        yield db, database_url
    finally:
        try:
            sql(env, f"DROP DATABASE {name};")
        except BaseException:
            print("Check disposable database " + name, file=sys.stderr)
            raise


def configure(lab, address, digest, *, principal="alpha"):
    (lab / "session").mkdir(mode=0o700)
    # The pinned broker forces the authenticated CN as the effective client ID.
    gateway = dict(principal=principal, client_id=principal, uplink=UP)
    owner = dict(broker="broker-a", adapter_principal="probe", adapter_client_id="probe")
    config = dict(**owner, host=address, port=8883, ca_file=str(lab / "ca.crt"),
                  certificate_file=str(lab / "probe.crt"), private_key_file=str(lab / "probe.key"),
                  session_dir=str(lab / "session"), retired_uplinks=[],
                  mapping=dict(**gateway, tenant_id="tenant-a", asset_id="asset-01", channel_id="lab-a",
                               authority="lab", identifier="gw01", route_revision=1,
                               package_id="synthetic.mqtt-gateway", package_version="1",
                               digest=digest, world="identity-v1", policy_version=1),
                  grant=dict(**gateway, **owner, receipt=RECEIPT, active=True))
    path = lab / "config.json"
    path.write_text(json.dumps(config))
    return str(path)


@contextmanager
def process(command, env, *, cwd=None):
    with subprocess.Popen(command, env=env, cwd=cwd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, bufsize=0) as child:
        try:
            yield child
        finally:
            if child.poll() is None:
                child.kill()
            child.wait()


def stop(child):
    child.terminate()
    require(child.wait(timeout=10) == 0, "graceful termination")


def expect_line(stream, expected):
    require(select.select([stream], [], [], 15)[0] and stream.readline(256) == expected + b"\n",
            expected.decode())


def until(db, query, expected, timeout=10):
    deadline = time.monotonic() + timeout
    while sql(db, query) != expected:
        require(time.monotonic() < deadline, "database condition")


def field(text):
    return len(text).to_bytes(2) + text.encode("ascii")


def send(client, header, body):
    # All test vectors and responses fit a single remaining-length octet.
    require(len(body) < 128, "packet size")
    client.sendall(bytes([header, len(body)]) + body)


def read(client):
    def exact(size):
        data = bytearray()
        while len(data) < size:
            part = client.recv(size - len(data))
            require(part, "broker disconnected")
            data.extend(part)
        return bytes(data)

    header, size = exact(2)
    require(size < 128, "unexpected long packet")
    return header, exact(size)


def subscribe(client):
    # MQTT 5 Clean Start, expiry zero, Receive Maximum one.
    send(client, 0x10, field("MQTT") + bytes.fromhex("05 02 003c 03 21 0001") + field("alpha"))
    header, body = read(client)
    require(header == 0x20 and body[:2] == b"\0\0", "CONNACK")
    send(client, 0x82, b"\0\1\0" + field(RECEIPT) + b"\1")
    require(read(client) == (0x90, b"\0\1\0\1"), "receipt SUBACK")


def publish(client, number, event, topic=UP):
    send(client, 0x32, field(topic) + number.to_bytes(2) + b"\0" + bytes.fromhex(event["payload"]))


def puback(client, number, denied=False, *, packet=None):
    header, body = read(client) if packet is None else packet
    require(header == 0x40 and body[:2] == number.to_bytes(2)
            and body[2:] in ((b"\x87", b"\x87\0") if denied else (b"", b"\0", b"\0\0")),
            "broker denial" if denied else "publisher PUBACK")


def check_receipt(packet, version, event):
    return receipt_number(packet, version, RECEIPT, bytes.fromhex(event["matching_receipt"]))


def receipt_number(packet, version, destination, expected):
    header, body = packet
    topic = field(destination)
    number = body[len(topic):len(topic) + 2]
    properties = b"\0" if version == "5.0" else b""
    require(header == 0x32 and len(number) == 2 and number != b"\0\0"
            and body == topic + number + properties + expected,
            "matching application receipt")
    return number


def receipt(client, event, *, packet=None):
    number = check_receipt(read(client) if packet is None else packet, "5.0", event)
    send(client, 0x40, number)


def no_receipt(client):
    send(client, 0xc0, b"")
    require(read(client) == (0xd0, b""), "unexpected receipt before PINGRESP")


def component(lab, binaries, *, canrover=False, guest_dir="target/mqtt-guest"):
    name = "fleetiq_canrover.wasm" if canrover else "fleetiq_mqtt_gateway.wasm"
    module = Path(guest_dir) / "wasm32-unknown-unknown/release" / name
    path = lab / name
    run_quiet("componentize", [binaries / "examples/componentize", module, path],
              env={}, stdout=subprocess.PIPE, timeout=30)
    artifact = path.read_bytes()
    run_quiet("admission", [binaries / "fleetiq-protocol-admission", "identity-v1"],
              env={}, input=artifact, stdout=subprocess.PIPE, timeout=30)
    return artifact


@contextmanager
def connection(lab, host, principal):
    tls = ssl.create_default_context(cafile=str(lab / "ca.crt"))
    tls.load_cert_chain(lab / f"{principal}.crt", lab / f"{principal}.key")
    with socket.create_connection((host, 8883), 10) as raw:
        with tls.wrap_socket(raw, server_hostname=host) as client:
            yield client


@contextmanager
def publisher(lab, host):
    with connection(lab, host, "alpha") as client:
        subscribe(client)
        yield client


def drill(lab, binaries):
    examples = json.loads(Path("contracts/mqtt/v1/examples.json").read_text())
    artifact = component(lab, binaries)
    with database(binaries, artifact) as (db, url), broker(lab) as host, publisher(lab, host) as client:
        config = configure(lab, host, hashlib.sha256(artifact).hexdigest())
        first = examples["events"]["A"]
        publish(client, 2, first, examples["foreign_uplink"])
        puback(client, 2, denied=True)
        print("Foreign uplink denied", flush=True)
        server = binaries / "fleetiq-server"
        command = [server, "ingest-mqtt"]
        env = dict(DATABASE_URL=url, FLEETIQ_MQTT_CONFIG=config)
        with process(PSQL, db) as gate:
            gate.stdin.write(b"BEGIN; LOCK _sqlx_migrations IN ACCESS EXCLUSIVE MODE; SELECT 1;\n")
            expect_line(gate.stdout, b"1")
            with process(command, env) as live:
                until(db, SCHEMA_WAITERS, "1")
                stop(live)
                # A disconnected backend can finish after the process exits.
                # Keep the gate held past its two-second lock timeout.
                until(db, SCHEMA_WAITERS, "0", timeout=3)
                print("Graceful SIGTERM during schema check", flush=True)
            gate.stdin.write(b"COMMIT; BEGIN; LOCK ingestion.replay_work IN SHARE MODE; SELECT 1;\n")
            expect_line(gate.stdout, b"1")
            with process(command, env) as live:
                expect_line(live.stderr, b"MQTT subscription ready")
                publish(client, 3, first)
                puback(client, 3)
                blocked(db, client)
                stop(live)
                until(db, REPLAY_WAITERS, "0", timeout=3)
                no_receipt(client)
                require(sql(db, "SELECT count(*) FROM ingestion.accepted_messages") == "0", "shutdown rollback")
                print("Graceful SIGTERM with replay lock held", flush=True)
            with process(command, env) as live:
                expect_line(live.stderr, b"MQTT subscription ready")
                blocked(db, client)
                gate.stdin.write(b"COMMIT;\n")
                gate.stdin.close()
                require(gate.wait(timeout=5) == 0, "release gate")
                exercise(db, url, server, live, client, first, examples["events"]["B"])


def blocked(db, client):
    # Prove the original and redelivered PUBLISH both wait for the same lock.
    until(db, REPLAY_WAITERS, "1")
    no_receipt(client)
    require(sql(db, "SELECT count(*) FROM ingestion.accepted_messages") == "0", "partial commit")


def exercise(db, url, server, live, client, first, conflict):
    receipt(client, first)
    winner = sql(db, FRAME)
    require(winner.split("|")[:4] == ["tenant-a", "asset-01", first["message_id"], first["payload"]]
            and winner.split("|")[-1].isdigit(), "exact accepted message")
    work = """SELECT message_id, session_id, sequence, octet_length(pre_state), status, generation
              FROM ingestion.replay_work"""
    origin = """SELECT message_id, encode(event_key, 'hex'), uplink FROM ingestion.mqtt_origins"""
    identity = first["message_id"]
    require(sql(db, origin) == f"{identity}|{first['key']}|{UP}"
            and sql(db, work) == f"{identity}|{identity}|1|0|pending|0", "origin and pending work")
    print("Gated first receipt and exact committed frame verified", flush=True)

    expected = f"tenant-a|{identity}|gateway|count|integer|{first['integer']}|good|t|t"
    with process([server, "replay-worker"], {"DATABASE_URL": url}) as worker:
        until(db, OBSERVATION, expected)
        stop(worker)
    no_receipt(client)
    print("Fenced replay produced one observation without a receipt", flush=True)
    publish(client, 4, first)
    puback(client, 4)
    receipt(client, first)
    publish(client, 5, conflict)
    puback(client, 5)
    expect_line(live.stderr, b"MQTT acceptance denied")
    require(live.wait(timeout=10) == 1, "conflict isolation")
    no_receipt(client)
    require(sql(db, FRAME) == winner and sql(db, origin) == f"{identity}|{first['key']}|{UP}"
            and sql(db, work) == f"{identity}|{identity}|1|0|completed|1"
            and sql(db, OBSERVATION) == expected, "unchanged winner and single completion")
    print("Exact retry confirmed and conflicting retry isolated", flush=True)


if __name__ == "__main__":
    require(len(sys.argv) == 2 and os.getuid() and os.environ.get("FLEETIQ_DEPLOY")
            and os.environ.get("DATABASE_URL"), "set FLEETIQ_DEPLOY and DATABASE_URL and supply binary directory")
    os.umask(0o077)
    try:
        with tempfile.TemporaryDirectory(dir="/dev/shm", prefix="mqtt-ingest-") as directory:
            drill(Path(directory), Path(sys.argv[1]).resolve(strict=True))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        raise SystemExit(f"MQTT drill incomplete ({type(error).__name__})") from None
    print("Synthetic MQTT ingest, replay, conflict and cleanup passed")
