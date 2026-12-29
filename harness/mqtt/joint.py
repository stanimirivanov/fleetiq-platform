"""One private CANRover qualification run. Only serve can contact a broker."""
from hashlib import file_digest, sha256
from ipaddress import IPv4Address, IPv4Network
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys
from urllib.parse import unquote, urlsplit

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from ingest import component, require, sql
from run import run_quiet

FIELDS = {"host", "port", "transport", "org", "did", "catalogue", "max_payload", "provisioned_ms"}
NETWORKS = [IPv4Network(value) for value in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")]


def validate(plan, *, active):
    require(isinstance(plan, dict) and set(plan) == FIELDS
            and all(type(plan[k]) is str for k in FIELDS - {"port", "max_payload", "provisioned_ms"})
            and re.fullmatch("[a-z0-9-]{2,16}", plan["org"])
            and re.fullmatch("[A-Z0-9][A-Z0-9-]{2,31}", plan["did"])
            and type(plan["port"]) is int and 1 <= plan["port"] <= 65535
            and plan["transport"] in ("mtls", "plaintext"), "private profile")
    host = IPv4Address(plan["host"])
    if active:
        require(any(host in net for net in NETWORKS)
                and plan["transport"] == "mtls" and plan["port"] == 8883,
                "active qualification requires private mutual TLS")
        require(plan["catalogue"] == "battery-a1-bus0"
                and type(plan["max_payload"]) is int and 512 <= plan["max_payload"] <= 16384
                and type(plan["provisioned_ms"]) is int and 0 <= plan["provisioned_ms"] < 2**63,
                "verified catalogue, payload limit and provisioning instant")


def database(value):
    url = urlsplit(value)
    require(url.scheme in ("postgres", "postgresql") and url.hostname == "127.0.0.1"
            and url.username and url.port and not url.query and not url.fragment
            and re.fullmatch("/mqtt_joint_[a-f0-9]{32}", url.path), "dedicated loopback database")
    return dict(PATH=os.environ["PATH"], PGHOST=url.hostname, PGPORT=str(url.port),
                PGUSER=unquote(url.username), PGPASSWORD=unquote(url.password or ""), PGDATABASE=url.path[1:])


def private(path):
    info = path.lstat()
    require(info.st_uid == os.getuid() and info.st_mode & 0o077 == 0
            and not path.is_symlink(), "private run directory and files")


def executable_hash(path):
    with path.open("rb") as stream:
        return file_digest(stream, "sha256").hexdigest()


def binding(root, plan, db, binaries):
    return dict(profile=plan, database=db["PGDATABASE"], port=db["PGPORT"],
                programs={name: executable_hash(binaries / name) for name in
                          ("boot_subscriber", "fleetiq-protocol-live")},
                inputs={name: sha256((root / name).read_bytes()).hexdigest() for name in
                        ("server.json", "inventory.json", "digest", "ca.crt", "probe.crt", "probe.key")})


def prepare(root, plan, db, url, binaries):
    # CREATE must succeed before migrating. A retry never adopts or drops a
    # possibly unrelated database, even after an uncertain initial response.
    require(not any((root / name).exists() or (root / name).is_symlink() for name in
                    ("digest", "server.json", "binding.json", "login", "fleetiq_canrover.wasm")),
            "new run directory required")
    (root / "session").mkdir(mode=0o700)
    artifact = component(root, binaries, canrover=True, guest_dir="target/telemetry-guest")
    (root / "digest").write_bytes(sha256(artifact).digest())
    server = {key: plan[key] for key in ("host", "org", "did", "max_payload", "provisioned_ms")}
    (root / "server.json").write_text(json.dumps(server))
    fixed = binding(root, plan, db, binaries)
    sql(dict(db, PGDATABASE="postgres"), "CREATE DATABASE " + db["PGDATABASE"] + " TEMPLATE template0;")
    run_quiet("migrate", [binaries / "fleetiq-server", "migrate"], env={"DATABASE_URL": url},
              stdout=subprocess.PIPE, timeout=60)
    sql(db, "\\set package canrover.fms\n\\set kind canrover\n\\set device " + plan["did"]
        + "\n\\set artifact " + artifact.hex() + "\n" + (HERE / "ingest.sql").read_text())
    secret = secrets.token_hex(24)
    role = db["PGDATABASE"]
    sql(db, f"\\set role {role}\n\\set secret {secret}\n" + (HERE / "joint_grants.sql").read_text())
    with (root / "login").open("x") as login:
        login.write(f"postgresql://{role}:{secret}@127.0.0.1:{db['PGPORT']}/{role}")
    (root / "binding.json").write_text(json.dumps(fixed))


def main(args):
    if not args:
        print("Standby. No connection requested.")
        return
    require(len(args) == 2 and args[0] in ("standby", "prepare", "serve", "report"),
            "usage: joint.py standby|prepare|serve|report PRIVATE_PROFILE")
    action, path = args[0], Path(args[1]).absolute()
    root = path.parent
    private(root)
    private(path)
    plan = json.loads(path.read_bytes())
    validate(plan, active=action != "standby")
    if action == "standby":
        print("Standby. Profile read offline. No connection or receipt authority.")
        return
    if action == "prepare":
        url = os.environ["DATABASE_URL"]
    else:
        private(root / "login")
        url = (root / "login").read_text()
    db = database(url)
    require(action == "prepare" or db["PGUSER"] == db["PGDATABASE"], "restricted login")
    if action == "report":
        fixed = json.loads((root / "binding.json").read_bytes())
        require((plan, db["PGDATABASE"], db["PGPORT"]) ==
                (fixed["profile"], fixed["database"], fixed["port"]), "run binding")
        print(sql(db, (HERE / "joint_report.sql").read_text()))
        return

    binaries = Path(os.environ["JOINT_BIN"]).resolve(strict=True)
    private(binaries)
    private(root / "probe.key")
    if action == "prepare":
        prepare(root, plan, db, url, binaries)
        print("Prepared. Broker disconnected.")
        return
    private(root / "session")
    require(binding(root, plan, db, binaries) == json.loads((root / "binding.json").read_bytes()),
            "run configuration changed")
    os.chdir(root)
    program = binaries / "boot_subscriber"
    os.execve(program, [str(program), "--joint"], {"DATABASE_URL": url})


if __name__ == "__main__":
    os.umask(0o077)
    try:
        main(sys.argv[1:])
    except (OSError, KeyError, ValueError, TypeError):
        sys.exit("Cannot read private run settings or start server.")
