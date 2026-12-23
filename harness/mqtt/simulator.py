"""Private simulator command and bounded loopback fault gate for the v1 drill."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import ssl
import subprocess
import tempfile
import time

from ingest import RECEIPT, UP, connection, field, process, puback, read, require, send
from run import run_quiet

REVISION = "22270c09200db788c60df5bb237c87bb21d9b5c1"


@contextmanager
def simulator():
    # Ignore the peer's working tree, build output and local replacement refs.
    with tempfile.TemporaryDirectory(dir="target", prefix="mqtt-source-") as directory:
        root = Path(directory).resolve()
        env = dict(PATH=os.environ["PATH"], HOME=os.environ["HOME"])
        archive = run_quiet("simulator source", ["git", "--no-replace-objects", "-C",
                            os.environ["FLEETIQ_SIMULATOR"], "archive", REVISION,
                            "package.json", "pnpm-lock.yaml", "src"],
                            env=env, stdout=subprocess.PIPE, timeout=15)
        run_quiet("extract simulator", ["tar", "-xf", "-"], input=archive, cwd=root,
                  env=env, stdout=subprocess.PIPE, timeout=15)
        for tool, version in (("node", "v24.18.0"), ("pnpm", "12.30.1")):
            require(run_quiet(tool, [tool, "--version"], env=env, cwd=root, text=True,
                              stdout=subprocess.PIPE, timeout=15).strip() == version, tool + " version")
        run_quiet("offline simulator dependencies", ["pnpm", "install", "--offline", "--prod",
                  "--frozen-lockfile", "--ignore-scripts"], env=env, cwd=root,
                  stdout=subprocess.PIPE, timeout=60)
        yield root / "src/cli.ts"


class Sender:
    """One private spool and one approved endpoint across process restarts."""

    def __init__(self, cli, state, lab, version, port):
        self.config = state / "sender.json"
        self.checkpoint = state / "private-mqtt/checkpoint.json"
        self.target = dict(version=version, port=port, epoch="0001020304050607",
                           ca=(lab / "ca.crt").read_text(), cert=(lab / "publisher-a.crt").read_text(),
                           key=(lab / "publisher-a.key").read_text())
        self.command = ["node", cli, "mqtt", "--config", self.config,
                        "--allow-test-target", f"127.0.0.1:{port}"]
        with self.start("init") as child:
            self.result(child, "initialized", 0, "none")

    def start(self, action):
        config = dict(self.target, action=action)
        if action == "publish":
            config["count"] = -7
        self.config.write_text(json.dumps(config))
        return process(self.command, {"PATH": os.environ["PATH"]})

    def result(self, child, status, attempts, puback):
        require(child.wait(timeout=10) == 0 and json.loads(child.stdout.read()) ==
                dict(status=status, attempts=attempts, puback=puback), "simulator " + status)

    def saved(self):
        return json.loads(json.loads(self.checkpoint.read_text())["body"])

    def verify(self, event, attempt, pending, puback):
        saved = self.saved()
        require(saved["epoch"] + saved["counter"] == event["key"] and saved["attempts"] == attempt
                and saved["pending"] == (event["payload"] if pending else None)
                and saved["puback"] == puback, "durable simulator checkpoint")

    def interrupt(self, child, event, attempt):
        # The sender commits the broker outcome when the exchange ends, before retry backoff.
        deadline = time.monotonic() + 2
        while self.saved()["puback"] != "accepted":
            require(child.poll() is None and time.monotonic() < deadline, "pending after PUBACK")
            time.sleep(0.01)
        child.kill()
        require(child.wait(timeout=5) == -9, "simulator interruption")
        self.verify(event, attempt, True, "accepted")


def check_receipt(packet, version, event):
    header, body = packet
    topic = field(RECEIPT)
    number = body[len(topic):len(topic) + 2]
    properties = b"\0" if version == "5.0" else b""
    require(header == 0x32 and len(number) == 2 and number != b"\0\0"
            and body == topic + number + properties + bytes.fromhex(event["matching_receipt"]),
            "matching application receipt")
    return number


def check_publish(packet, version, event, attempt):
    number = (attempt + 1).to_bytes(2)
    properties = b"\0" if version == "5.0" else b""
    require(packet == (0x32, field(UP) + number + properties + bytes.fromhex(event["payload"])),
            "exact simulator PUBLISH")


@contextmanager
def exchange(listener, lab, host, version, event, attempt):
    """Relay only the reviewed CLI exchange. Both TLS hops enforce mutual authentication."""
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(lab / "server/broker.crt", lab / "server/broker.key")
    tls.load_verify_locations(lab / "ca.crt")
    tls.verify_mode = ssl.CERT_REQUIRED
    raw, _ = listener.accept()
    with raw:
        raw.settimeout(10)
        with tls.wrap_socket(raw, server_side=True) as sender, connection(lab, host, "publisher-a") as broker:
            cert = ssl.PEM_cert_to_DER_cert((lab / "publisher-a.crt").read_text())
            require(sender.getpeercert(binary_form=True) == cert, "gateway identity")
            v5 = version == "5.0"
            options = bytes.fromhex("05 02 001e 08 21 0001 27 00000400" if v5 else "04 02 001e")
            connect = (0x10, field("MQTT") + options + field("gateway-a"))
            require(read(sender) == connect, "simulator CONNECT")
            send(broker, *connect)
            reply = read(broker)
            require(reply[0] == 0x20 and reply[1][:2] == b"\0\0", "broker CONNACK")
            send(sender, *reply)
            prefix = b"\0\1\0" if v5 else b"\0\1"
            subscribe = (0x82, prefix + field(RECEIPT) + (b"\x09" if v5 else b"\1"))
            require(read(sender) == subscribe, "simulator SUBSCRIBE")
            send(broker, *subscribe)
            reply = read(broker)
            require(reply == (0x90, prefix + b"\1"), "broker SUBACK")
            send(sender, *reply)
            packet = read(sender)
            check_publish(packet, version, event, attempt)
            started = time.monotonic()
            send(broker, *packet)
            ack = read(broker)
            puback(broker, attempt + 1, packet=ack)
            send(sender, *ack)
            yield sender, broker
            require(time.monotonic() - started <= 10, "ten-second exchange budget")
