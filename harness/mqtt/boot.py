"""One real CANRover boot across application receipt loss and restart."""
from contextlib import contextmanager
from dataclasses import dataclass
from hashlib import sha256
import json
import os
import re
from pathlib import Path
import shutil
import signal
import socket
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from canrover import RECORDS, cbor, entry, receipt
from fms import ACK, DEVICE, PREFIX, admission, configure, publish, publisher
from ingest import (component, database, field, laboratory, no_receipt, process, puback,
                    read, receipt_number, require, send, sql, stop, until)
from simulator import connect_sender, simulator

REVISION = "54ba891688e06854f1173b5b67725a9a2dd21897"

BOOT = next(record for record in RECORDS if record["name"] == "E1-boot")
EVENT = PREFIX + "evt"


def check_receipt(packet, version):
    return receipt_number(packet, version, ACK, receipt([entry(BOOT, "accepted")]))


@contextmanager
def subscriber(command, env, lab):
    with process(command, env, cwd=lab) as live:
        try:
            yield live
        finally:
            # Even a failed assertion must drain the isolated worker. The
            # process owner retains a hard kill fallback if shutdown times out.
            stop(live)


def inventory(policy):
    """Translate the lab's actual Dynamic Security ACL, never the expected mapping."""
    denied = dict(publishClientSend=False, publishClientReceive=False, subscribe=False, unsubscribe=False)
    require(set(policy) == {"defaultACLAccess", "clients", "roles"}
            and policy["defaultACLAccess"] == denied and len(policy["roles"]) == 2, "ACL defaults")
    grants = []
    clients = []
    for role in policy["roles"]:
        user = role["rolename"]
        clients.append(dict(username=user, clientid=user, roles=[dict(rolename=user)]))
        require(set(role) == {"rolename", "acls"}, "ACL role")
        rights = {"publishClientSend": [], "publishClientReceive": [], "subscribeLiteral": []}
        for grant in role["acls"]:
            kind = grant["acltype"]
            require(kind in rights and set(grant) == {"acltype", "topic", "allow"}
                    and grant["allow"] is True, "ACL right")
            rights[kind].append(grant["topic"])
        require(sorted(rights["publishClientReceive"]) == sorted(rights["subscribeLiteral"]),
                "ACL subscription and delivery")
        for kind, access in (("publishClientSend", "publish"), ("publishClientReceive", "receive")):
            grants.extend((user, access, topic) for topic in rights[kind])
    require(policy["clients"] == clients and len(grants) == 18, "ACL exclusive identities")
    return grants


def relay_boot(sender, broker, version):
    """E1 has a two-octet remaining length. Never accept a peer-supplied size."""
    props = b"\0" if version == "5.0" else b""
    body = field(EVENT) + b"\0\2" + props + bytes.fromhex(BOOT["publish_cbor_hex"])
    expected = bytes([0x32, 0x80 | len(body) % 128, 1]) + body
    frame = bytearray()
    while len(frame) < len(expected):
        part = sender.recv(len(expected) - len(frame))
        frame.extend(part)
        require(part and expected.startswith(frame), "exact simulator boot PUBLISH")
    broker.sendall(frame)


def check_state(saved, binding, status):
    ring, boot, sequence = BOOT["identity"]
    original = dict(ring=ring, b=boot, sq=sequence, record=BOOT["publish_cbor_hex"],
                    digest=BOOT["receipt_digest_hex"])
    pending = status == "pending"
    expected = dict(version="canrover-boot-v1", binding=binding, pending=original if pending else None,
                    outcome=None if pending else "accepted")
    require(status in ("pending", "accepted") and saved == expected, "durable boot checkpoint")


class BootSender:
    def __init__(self, cli, state, lab, version, port):
        self.config = state / "config.json"
        self.checkpoint = state / "private-canrover/checkpoint.json"
        self.target = dict(version=version, port=port, ca=(lab / "ca.crt").read_text(),
                           cert=(lab / f"{DEVICE}.crt").read_text(),
                           key=(lab / f"{DEVICE}.key").read_text())
        self.command = ["node", cli, "canrover-boot", "--config", self.config,
                        "--allow-test-target", f"127.0.0.1:{port}"]
        self.binding = None

    def start(self, action):
        self.config.write_text(json.dumps(dict(self.target, action=action)))
        return process(self.command, {"PATH": os.environ["PATH"]})

    def verify(self, status):
        envelope = json.loads(self.checkpoint.read_text())
        require(sha256(envelope["body"].encode()).hexdigest() == envelope["checksum"],
                "boot checkpoint checksum")
        saved = json.loads(envelope["body"])
        if self.binding is None:
            self.binding = saved["binding"]
            require(re.fullmatch("[0-9a-f]{64}", self.binding), "boot binding")
        check_state(saved, self.binding, status)

    def result(self, child, puback):
        code = child.wait(timeout=10)
        status = {0: "accepted", 3: "pending"}.get(code)
        require(status and json.loads(child.stdout.read()) == dict(status=status, puback=puback),
                "boot sender result")
        self.verify(status)
        return status


COUNTS = """SELECT (SELECT count(*) FROM ingestion.accepted_messages),
                   (SELECT count(*) FROM ingestion.canrover_events),
                   (SELECT count(*) FROM ingestion.canrover_application_work),
                   (SELECT count(*) FROM ingestion.replay_work)"""
HISTORY = """SELECT m.tenant_id, m.device_asset_id, m.message_id, m.protocol_package_id,
                    m.protocol_package_version, e.channel_id, e.route_revision, e.authority, e.org,
                    e.did, e.ring, e.boot, e.ring_sequence, e.topic, e.qos, e.history,
                    encode(m.payload, 'hex'), encode(e.stable_bytes, 'hex'), e.outcome, w.status,
                    m.received_at_ms, encode(e.execution_sha256, 'hex')
             FROM ingestion.accepted_messages m
             JOIN ingestion.canrover_events e USING (tenant_id, message_id, device_asset_id)
             JOIN ingestion.canrover_application_work w USING (tenant_id, message_id)"""


def history(db, first):
    require(sql(db, COUNTS) == "1|1|1|0", "one boot, one pending delivery and no protocol replay")
    row = sql(db, HISTORY).split("|")
    # ADR 0172 with the fixed tenant, asset and E1 key, independent of the host.
    message = "canrover.v1.b93dd8bbeda3718a7493f715ba465d1988f25bdef16ea91ea7d4ae737f51d467"
    require(row[:-2] == ["tenant-a", "asset-01", message, "canrover.fms", "1", "lab-a", "1",
                         "lab", "demo", DEVICE, "e", "412", "1129", EVENT, "1", "f",
                         BOOT["publish_cbor_hex"], BOOT["digest_input_hex"], "accepted", "pending"]
            and row[-2].isdigit() and len(row[-1]) == 64, "committed E1 and pending work")
    require(first is None or row == first, "original boot history across restart")
    return row


def snapshot(peer, suffix, attempt, online):
    payload = cbor(dict(mt=suffix, cn=attempt, online=online))
    client, props = peer
    if props and attempt == 1 and online:
        # MQTT 5 before the very first subscription. The broker must say
        # "No matching subscribers" and subsequently restore both snapshots.
        send(client, 0x33, field(PREFIX + suffix) + b"\0\2" + props + payload)
        header, body = read(client)
        require(header == 0x40 and body in (b"\0\2\x10", b"\0\2\x10\0"),
                "offline retained snapshot PUBACK")
    else:
        publish(peer, suffix, payload, retained=True)
    return f"{PREFIX}{suffix}|{payload.hex()}"


def observed(db, evidence):
    until(db, """SELECT DISTINCT topic COLLATE "C", encode(payload, 'hex') FROM lab.snapshots
                 ORDER BY 1, 2""", "\n".join(sorted(evidence)))


@dataclass(frozen=True, repr=False)
class Endpoint:
    lab: Path
    host: str
    version: str
    listener: socket.socket

    def publisher(self):
        return publisher(self.lab, self.host, 5 if self.version == "5.0" else 4)

    def connect(self):
        return connect_sender(self.listener, self.lab, self.host, self.version, principal=DEVICE,
                              client_id=DEVICE, topic=ACK, keep_alive=180)


def exchange(sender, endpoint, db, first, fault):
    with sender.start("publish" if first is None else "resume") as child:
        with endpoint.connect() as (peer, broker):
            sender.verify("pending")
            relay_boot(peer, broker, endpoint.version)
            ack = read(broker)
            puback(broker, 2, packet=ack)
            send(peer, *ack)
            packet = read(broker)
            number = check_receipt(packet, endpoint.version)
            first = history(db, first)
            sender.verify("pending")
            if fault != "drop":
                header, body = packet
                if fault == "wrong-digest":
                    body = body[:-1] + bytes([body[-1] ^ 1])
                send(peer, header, body)
                require(read(peer) == (0x40, number), "device receipt PUBACK")
                send(broker, 0x40, number)
                no_receipt(broker)
        return sender.result(child, "accepted"), first


def exercise(cli, state, endpoint, binaries, db, url, omit):
    lab = endpoint.lab
    # The live worker must be a regular file beside the calling executable.
    for source in (binaries / "examples/boot_subscriber", binaries / "fleetiq-protocol-live"):
        shutil.copy(source, state / source.name)
    (lab / "session").mkdir()
    sql(db, "CREATE SCHEMA lab; CREATE TABLE lab.snapshots (topic text NOT NULL, payload bytea NOT NULL);")
    sender = BootSender(cli, state, lab, endpoint.version, endpoint.listener.getsockname()[1])
    first = None
    evidence = []
    for attempt, fault in enumerate(("drop", "wrong-digest", "drop" if omit else "forward"), 1):
        # The single-record CLI does not send birth traffic. Precede it with
        # retained snapshots from the independent same-device publisher.
        (lab / "inventory.json").write_text(json.dumps(inventory(json.loads((lab / "acl").read_text()))))
        with endpoint.publisher() as peer:
            evidence.append(snapshot(peer, "meta", attempt, True))
            evidence.append(snapshot(peer, "status", attempt, True))
        with subscriber([state / "boot_subscriber", endpoint.host], {"DATABASE_URL": url}, lab):
            observed(db, evidence)
            if first is None:
                require(sql(db, COUNTS) == "0|0|0|0", "no event from retained state")
            else:
                history(db, first)
                sender.verify("pending")
            status, first = exchange(sender, endpoint, db, first, fault)
            # With one in flight the marker can reach the same subscriber only
            # after the boot PUBACK. A queued copy cannot explain the next receipt.
            with endpoint.publisher() as peer:
                evidence.append(snapshot(peer, "status", attempt, False))
                observed(db, evidence)
                no_receipt(peer[0])
        history(db, first)
        if fault != "forward":
            require(status == "pending", "premature boot release")
        print(endpoint.version, fault, "broker PUBACK accepted, sender", status, "events 1, work pending 1")
    if status == "accepted":
        with sender.start("resume") as child:
            require(sender.result(child, "none") == "accepted", "terminal restart")
    return status


def main():
    required = ("FLEETIQ_SIMULATOR", "FLEETIQ_DEPLOY", "DATABASE_URL")
    require(len(sys.argv) >= 2 and sys.argv[2:] in ([], ["--omit-receipt"])
            and os.getuid() and all(os.environ.get(key) for key in required), "check prerequisites")
    os.umask(0o077)
    binaries = Path(sys.argv[1]).resolve(strict=True)
    results = []
    with simulator(REVISION) as cli:
        for version in ("3.1.1", "5.0"):
            with (tempfile.TemporaryDirectory(dir="/dev/shm", prefix="fms-boot-") as directory,
                  tempfile.TemporaryDirectory(dir="/var/tmp", prefix="fms-state-") as state,
                  socket.create_server(("127.0.0.1", 0), backlog=1) as listener):
                lab = Path(directory)
                listener.settimeout(15)
                artifact = component(lab, binaries, canrover=True)
                (lab / "digest").write_bytes(sha256(artifact).digest())
                with (database(binaries, artifact, canrover=True) as (db, url),
                      laboratory(lab, DEVICE, localhost=True) as (host, compose)):
                    configure(lab)
                    compose("up", "-d", "--wait", "broker")
                    admission(lab, host)
                    endpoint = Endpoint(lab, host, version, listener)
                    results.append(exercise(cli, Path(state), endpoint, binaries, db, url,
                                            bool(sys.argv[2:])))
            print(version, "cleanup passed")
    require(results == ["accepted", "accepted"], "missing boot receipt after restart")


def terminate(_signum, _frame):
    raise SystemExit("CANRover interoperability interrupted")


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminate)
    try:
        main()
    except Exception as error:
        raise SystemExit(f"CANRover drill incomplete ({type(error).__name__})") from None
    print("Both CANRover simulator versions and cleanup passed")
