"""Two-bus engineering bench. Only an explicitly confirmed serve starts MQTT."""
import json
import os
import secrets
import stat
from hashlib import sha256
from pathlib import Path
import sys
from ipaddress import IPv4Address

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from joint import database, executable_hash, private, require, sql, validate as profile

START = ["--start", "--restricted", "--emulator-off", "--sole-writer", "--disposable"]
J3_START = ["--start", "--adapted-j3", "--emulator-off", "--sole-writer", "--disposable"]


def read_settings(path):
    private(path)
    fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(fd)
        require(stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid()
                and info.st_mode & 0o077 == 0, "private regular file")
        raw = stream.read(4097)
        require(len(raw) <= 4096, "oversized bench settings")
        return raw


def unique_fields(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "duplicate private setting")
    return result


def mqtt_login(root):
    raw = read_settings(root / "mqtt-login.json")
    login = json.loads(raw.decode("utf-8"), object_pairs_hook=unique_fields)
    require(isinstance(login, dict) and set(login) == {"username", "password"}
            and all(isinstance(s, str) and s.strip() and s.isprintable()
                    for s in login.values()), "invalid private MQTT login")
    return raw


def validate(plan):
    require(isinstance(plan, dict) and "provisioned_ms" not in plan, "bench profile")
    settings = dict(plan, provisioned_ms=None)
    adapted = settings.pop("mode", "") == "adapted-j3"
    require(adapted or "mode" not in plan, "unknown bench mode")
    profile(settings, active=False)
    host = IPv4Address(plan["host"])
    require(not (host.is_unspecified or host.is_multicast or host.is_reserved or host.is_link_local)
            and plan["transport"] == "plaintext" and (adapted or plan["port"] == 1883)
            and plan["max_payload"] == 1400 and type(plan["max_payload"]) is int
            and plan["catalogue"] == "es3000-enersys-v1", "two-bus engineering profile")
    return J3_START if adapted else START


def prepare(root, db, digest, binary, profile_digest):
    session = root / "bench-session"
    session.mkdir(mode=0o700)
    role = db["PGDATABASE"]
    secret = secrets.token_hex(24)
    sql(dict(db, PGDATABASE="postgres"), "CREATE DATABASE " + role + " TEMPLATE template0;")
    sql(db, f"\\set role {role}\n\\set secret {secret}\n\\set digest {digest}\n"
        + (HERE / "bench.sql").read_text())
    with (root / "bench-login").open("x") as login:
        login.write(f"postgresql://{role}:{secret}@127.0.0.1:{db['PGPORT']}/{role}")
    with (root / "bench-binding").open("x") as binding:
        binding.write(json.dumps([profile_digest, role, db["PGPORT"], executable_hash(binary)]))


def main(args):
    if not args:
        print("Standby. No connection requested.")
        return
    require(len(args) >= 2 and args[0] in ("standby", "prepare", "report", "serve"),
            "bench.py standby|prepare|report|serve PRIVATE_PROFILE")
    action, path = args[0], Path(args[1]).absolute()
    root = path.parent
    private(root)
    raw = read_settings(path)
    plan = json.loads(raw.decode("utf-8"), object_pairs_hook=unique_fields)
    start = validate(plan)
    require(args[2:] == (start if action == "serve" else []), "explicit bench authorization")
    profile_digest = sha256(raw).hexdigest()
    digest = profile_digest
    if start == J3_START and action != "report":
        # Bind the login at preparation. Offline reports remain readable after credential disposal.
        digest = sha256(raw + b"\0" + mqtt_login(root)).hexdigest()
    if action == "standby":
        print("Plaintext engineering bench only. Profile valid offline. No connection.")
        return
    require(path.name == "bench.json", "use a dedicated bench.json")
    if action == "prepare":
        prepare(root, database(os.environ["DATABASE_URL"]), digest,
                Path(os.environ["BENCH_BIN"]).resolve(strict=True), profile_digest)
        print("Prepared local engineering database. Broker disconnected.")
        return
    session = root / "bench-session"
    private(session)
    require(session.is_dir(), "expected a private session directory")
    url = read_settings(root / "bench-login").decode("ascii")
    db = database(url)
    binding = json.loads(read_settings(root / "bench-binding"))
    require(db["PGUSER"] == db["PGDATABASE"]
            and binding[:3] == [profile_digest, db["PGDATABASE"], db["PGPORT"]], "bench configuration changed")
    if action == "report":
        report = json.loads(sql(db, (HERE / "bench_report.sql").read_text()))
        if start == J3_START:
            report["mode"] = "adapted-j3-plaintext-engineering-only"
        print(json.dumps(report))
        return
    binary = Path(os.environ["BENCH_BIN"]).resolve(strict=True)
    require(binding[3:] == [executable_hash(binary)], "bench program changed")
    os.chdir(root)
    os.execve(binary, [str(binary), *start], {"DATABASE_URL": url, "BENCH_SHA256": digest})


if __name__ == "__main__":
    os.umask(0o077)
    try:
        main(sys.argv[1:])
    except (OSError, KeyError, ValueError, TypeError):
        sys.exit("Cannot read private bench settings or start server.")
