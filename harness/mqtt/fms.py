"""Private CANRover transport qualification with a controlled commit boundary."""
from contextlib import contextmanager
from hashlib import sha256
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from canrover import RECORDS, STORED, VECTORS, cbor, entry, receipt, recovery
from ingest import connection, expect_line, field, laboratory, no_receipt, puback, read, require, send
from interop import deny_anonymous

DEVICE = VECTORS["did"]
PREFIX = f"fms/v1/demo/dev/{DEVICE}/"
INPUTS = [PREFIX + name for name in
          ("status", "meta", "tlm/live", "tlm/hist", "evt", "alm", "diag", "recover")]
ACK = PREFIX + "ack"
FOREIGN = "fms/v1/demo/dev/OTHER/evt"


def configure(lab):
    config = lab / "mosquitto.conf"
    text = config.read_text()
    for before, after in (
            ("max_packet_size 65536", "max_packet_size 16489"),
            ("retain_available false", "retain_available true\nmax_qos 1"),
            ("acl_file /lab/acl", "plugin /usr/lib/mosquitto_dynamic_security.so\n"
                                 "plugin_opt_config_file /lab/acl")):
        require(text.splitlines().count(before) == 1, "broker fixture")
        text = text.replace(before, after)
    config.write_text(text)
    grants(lab)


def grants(lab, *, revoke=False):
    policy = dict(defaultACLAccess=dict(publishClientSend=False, publishClientReceive=False,
                                        subscribe=False, unsubscribe=False), clients=[], roles=[])
    for user, writes, reads in ((DEVICE, INPUTS, [ACK]), ("probe", [ACK], INPUTS)):
        policy["clients"].append(dict(username=user, clientid=user, roles=[dict(rolename=user)]))
        rights = [dict(acltype=kind, topic=topic, allow=True)
                  for kind, topics in (("publishClientSend", writes), ("subscribeLiteral", reads),
                                       ("publishClientReceive", reads)) for topic in topics]
        if revoke and user == "probe":
            rights.remove(dict(acltype="subscribeLiteral", topic=PREFIX + "diag", allow=True))
        policy["roles"].append(dict(rolename=user, acls=rights))
    (lab / "acl").write_text(json.dumps(policy))


def admission(lab, address):
    deny_anonymous(lab, address)
    for principal, allowed, forbidden in ((DEVICE, ACK, INPUTS[4]), ("probe", INPUTS[4], ACK)):
        with connection(lab, address, principal) as client:
            send(client, 0x10, field("MQTT") + bytes.fromhex("05 02 003c 00") + field(principal))
            header, body = read(client)
            require(header == 0x20 and body[:2] == b"\0\0", "authenticated CONNACK")
            for topic, code in ((allowed, 1), (forbidden, 0x87), (FOREIGN, 0x87),
                                (PREFIX + "#", 0x87), (PREFIX + "+", 0x87),
                                ("$share/group/" + allowed, 0x87)):
                send(client, 0x82, b"\0\1\0" + field(topic) + b"\1")
                require(read(client) == (0x90, bytes([0, 1, 0, code])), "literal subscription admission")
            for topic in (allowed, FOREIGN):
                send(client, 0x32, field(topic) + b"\0\1\0x")
                puback(client, 1, denied=True)
            if principal == DEVICE:
                # A 16,490-byte frame exceeds the whole-packet ceiling by one.
                publish((client, b"\0"), "tlm/live", bytes(16490 - 4 - len(field(INPUTS[2])) - 1), qos=0)
                header, reason = read(client)
                require(header == 0xe0 and reason[:1] == b"\x95", "oversized packet disconnect")
            else:
                send(client, 0xe0, b"")


@contextmanager
def subscriber(lab, address, binary, limit, *, ready=b"resumed"):
    with subprocess.Popen([binary, address, str(limit)], cwd=lab, env={"PATH": os.environ["PATH"]},
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0) as child:
        try:
            expect_line(child.stdout, ready)
            yield child
        finally:
            if child.poll() is None:
                child.kill()
            child.wait(timeout=10)


@contextmanager
def publisher(lab, address, level):
    props = b"\0" if level == 5 else b""
    with connection(lab, address, DEVICE) as client:
        will = cbor({"mt": "status", "online": False})
        send(client, 0x10, field("MQTT") + bytes([level, 0x2e, 0, 60]) + props + field(DEVICE)
             + props + field(PREFIX + "status") + len(will).to_bytes(2) + will)
        header, body = read(client)
        require(header == 0x20 and body[:2] == b"\0\0", "clean publisher")
        send(client, 0x82, b"\0\1" + props + field(ACK) + (b"\x09" if level == 5 else b"\1"))
        require(read(client) == (0x90, b"\0\1" + props + b"\1"), "publisher SUBACK")
        no_receipt(client)
        yield client, props
        send(client, 0xe0, b"")


def publish(peer, suffix, payload, qos=1, retained=False):
    client, props = peer
    topic = field(PREFIX + suffix)
    body = topic + (b"\0\2" if qos else b"") + props + payload
    length = bytearray()
    size = len(body)
    while size >= 128:
        length.append(128 | size % 128)
        size //= 128
    length.append(size)
    client.sendall(bytes([0x30 | (qos << 1) | retained]) + length + body)
    if qos:
        puback(client, 2)


def exchange(lab, child, peer, suffix, payload, response=None, *, qos=1, retained=False,
             retry=False, rollback=False):
    client, props = peer
    if not retry:
        publish(peer, suffix, payload, qos, retained)
    expect_line(child.stdout, b"retry" if retry else b"received")
    no_receipt(client)
    (lab / "expected").write_bytes(bytes([qos, retained]) + (PREFIX + suffix).encode() + b"\0" + payload)
    if response:
        (lab / "receipt").write_bytes(response)
    child.stdin.write(b"r" if rollback else b"c" if response else b"n")
    if rollback:
        expect_line(child.stdout, b"rollback")
        expect_line(child.stdout, b"MQTT Unavailable")
        require(child.wait(timeout=10) == 1, "rollback exit")
        no_receipt(client)
        return
    expect_line(child.stdout, b"committed")
    if response:
        expect_line(child.stdout, b"receipt")
        header, body = read(client)
        topic = field(ACK)
        number = body[len(topic):len(topic) + 2]
        require(header == 0x32 and len(number) == 2 and number != b"\0\0"
                and body == topic + number + props + response, "exact non-retained CBOR receipt")
        send(client, 0x40, number)
    if qos:
        expect_line(child.stdout, b"settle")
    no_receipt(client)


def limits(lab, child, peer, limit):
    # Transport-only opaque recovery bodies at maximum-width counters.
    for stored, length in ((False, 1133), (True, 1103)):
        identity = ["t", 0xffffffff, 0xfffffffe if stored else 0xffffffff]
        raw = (struct.pack("<BBBBIIQI", 1, 3, 0, 0, *identity[1:], 0, 0xffffffff) + bytes(1000)
               if stored else bytes(1062))
        envelope = recovery(identity, raw, stored=stored)
        require(len(envelope) == length, "recovery envelope boundary")
        ack = receipt([identity + ["quarantined", sha256(raw).digest()[:16]]])
        exchange(lab, child, peer, "recover", envelope, ack)
    exchange(lab, child, peer, "tlm/live", bytes(limit), qos=0)
    publish(peer, "tlm/live", bytes(limit + 1), qos=0)
    expect_line(child.stdout, b"MQTT Rejected")
    require(child.wait(timeout=10) == 1, "payload exceeded")
    no_receipt(peer[0])
    print("Both recovery boundaries and payload limit passed")


def restored_denial(lab, address, compose, binary, limit, event):
    # The old subscription still has delivery rights. Deny only a fresh
    # subscription to a different input while the valid event is queued.
    with publisher(lab, address, 5) as peer:
        publish(peer, "evt", event)
    compose("stop", "broker")
    grants(lab, revoke=True)
    compose("up", "-d", "--wait", "broker")
    with publisher(lab, address, 5) as peer, subscriber(
            lab, address, binary, limit, ready=b"MQTT Configuration") as child:
        require(child.wait(timeout=10) == 1, "incomplete restored grants")
        no_receipt(peer[0])
    # Independently inspect that disposable session after the owner has
    # stopped. Require both the specific refusal and the unsettled event.
    with connection(lab, address, "probe") as client:
        send(client, 0x10, field("MQTT") + bytes.fromhex("05 00 003c 08 11 00015180 21 0001")
             + field("probe"))
        kind, body = read(client)
        require(kind == 0x20 and body[:2] == b"\1\0", "preserved session")
        send(client, 0x82, b"\0\1\0" + field(PREFIX + "diag") + b"\x19")
        topic = field(PREFIX + "evt")
        size = len(topic) + 3 + len(event)
        with client.makefile("rb") as stream:
            # One two-octet remaining length for the pinned E1 event.
            frames = stream.read(6 + 3 + size)
        denial = b"\x90\x04\0\1\0\x87"
        require(frames.startswith(denial) or frames.endswith(denial), "restored subscription denial")
        redelivery = frames.removeprefix(denial).removesuffix(denial)
        prefix = bytes([0x3a, 128 | (size % 128), size // 128]) + topic
        require(redelivery.startswith(prefix) and redelivery[len(prefix) + 2:] == b"\0" + event,
                "unsettled event after denied grant")
    print("Restored session with a revoked subscription fenced")


def trial(lab, address, compose, binary, level, limit):
    (lab / "session").mkdir()
    event = bytes.fromhex(RECORDS[4]["publish_cbor_hex"])
    with subscriber(lab, address, binary, limit, ready=b"new") as child, publisher(lab, address, level) as peer:
        for name in ("meta", "status"):
            exchange(lab, child, peer, name, cbor({"mt": name}), retained=True)
        exchange(lab, child, peer, "tlm/live", bytes.fromhex(RECORDS[1]["publish_cbor_hex"]), qos=0)
        exchange(lab, child, peer, "evt", event, rollback=True)
    print("Controlled rollback withheld both effects")
    compose("stop", "broker")
    compose("exec", "-T", "keeper", "test", "-s", "/mosquitto/data/mosquitto.db")
    compose("up", "-d", "--wait", "broker")
    with publisher(lab, address, level) as peer, subscriber(lab, address, binary, limit) as child:
        exchange(lab, child, peer, "evt", event, receipt([entry(RECORDS[4], "accepted")]), retry=True)
        exchange(lab, child, peer, "tlm/hist", bytes.fromhex(RECORDS[0]["publish_cbor_hex"]),
                 bytes.fromhex(VECTORS["receipts"][0]["receipt_cbor_hex"]))
        exchange(lab, child, peer, "recover", bytes.fromhex(STORED["recovery"]["recovery_cbor_hex"]),
                 bytes.fromhex(STORED["receipt"]["receipt_cbor_hex"]))
        for name, vector in (("alm", RECORDS[5]), ("diag", RECORDS[6])):
            exchange(lab, child, peer, name, bytes.fromhex(vector["publish_cbor_hex"]),
                     receipt([entry(vector, "accepted")]))
        print("Restored delivery and ordered variable-length receipts passed")
        limits(lab, child, peer, limit)
    if level == 4:
        with subscriber(lab, address, binary, limit) as child, publisher(lab, address, level) as peer:
            publish(peer, "evt", event, retained=True)
            expect_line(child.stdout, b"MQTT Rejected")
            require(child.wait(timeout=10) == 1, "retained event")
            no_receipt(peer[0])
        print("Retained event rejected")
    else:
        restored_denial(lab, address, compose, binary, limit, event)


def main():
    if len(sys.argv) != 2 or not os.getuid() or not os.environ.get("FLEETIQ_DEPLOY"):
        raise SystemExit("Set FLEETIQ_DEPLOY and supply the example binary as a non-root user")
    binary = Path(sys.argv[1]).resolve(strict=True)
    os.umask(0o077)
    for level, limit in ((4, 1400), (5, 16384)):
        print(f"Checking publisher protocol level {level} with {limit}-byte limit")
        with tempfile.TemporaryDirectory(dir="/dev/shm", prefix="fms-") as directory:
            lab = Path(directory)
            with laboratory(lab, DEVICE) as (address, compose):
                configure(lab)
                compose("up", "-d", "--wait", "broker")
                admission(lab, address)
                trial(lab, address, compose, binary, level, limit)
    print("CANRover broker checks and cleanup passed")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        raise SystemExit(f"CANRover trial incomplete ({type(error).__name__})") from None
