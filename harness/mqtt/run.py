"""Run the isolated, synthetic MQTT 5 trial against deployment #211."""

import ipaddress
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import uuid

REVISION = "54bb44e1324962f99537307d3e5025df7d17f2e0"


def run_quiet(operation, command, **kwargs):
    """Report only trusted operation labels and process status."""
    try:
        return subprocess.run(command, check=True, stderr=subprocess.DEVNULL, **kwargs).stdout
    except subprocess.CalledProcessError as error:
        raise SystemExit(f"MQTT {operation} failed (exit {error.returncode})") from None
    except subprocess.TimeoutExpired as error:
        raise SystemExit(f"MQTT {operation} timed out after {error.timeout}s") from None
    except OSError as error:
        raise SystemExit(f"MQTT {operation} failed ({type(error).__name__})") from None


def issue(directory, address, *, gateway="alpha", localhost=False, consumer=False):
    """Issue disposable synthetic identities. Only the server mount enters Docker."""
    def openssl(operation, *args):
        run_quiet("OpenSSL " + operation, ["openssl", *args], cwd=directory,
                  timeout=10, stdout=subprocess.DEVNULL)

    (directory / "server").mkdir()
    identities = ("ca", "stranger", "server/broker", "probe", gateway)
    for name in (*identities, "reader") if consumer else identities:
        request = ["req", "-new", "-newkey", "ec", "-pkeyopt",
                   "ec_paramgen_curve:prime256v1", "-nodes", "-keyout", name + ".key",
                   "-subj", "/CN=" + Path(name).name]
        if name in ("ca", "stranger"):
            openssl("CA generation", *request, "-x509", "-days", "1", "-out", name + ".crt")
            continue
        openssl("certificate request", *request, "-out", "request.csr")
        usage = f"serverAuth\nsubjectAltName=IP:{address}" if name.startswith("server/") else "clientAuth"
        if localhost and name.startswith("server/"):
            usage += ",DNS:localhost"
        (directory / "extensions").write_text("extendedKeyUsage=" + usage + "\n")
        openssl("certificate signing", "x509", "-req", "-in", "request.csr", "-CA", "ca.crt", "-CAkey",
                "ca.key", "-days", "1", "-extfile", "extensions", "-out", name + ".crt")
    (directory / "ca.key").unlink()
    (directory / "stranger.key").unlink()
    (directory / "server/ca.crt").write_bytes((directory / "ca.crt").read_bytes())


def qualify(directory, binary):
    project = "mqtt-" + uuid.uuid4().hex
    env = dict(PATH=os.environ["PATH"], LAB_UID=str(os.getuid()),
               LAB_GID=str(os.getgid()), LAB_DIR=str(directory))
    for name in ("compose.yaml", "mosquitto.conf", "acl"):
        content = subprocess.check_output(
            ["git", "--no-replace-objects", "-C", os.environ["FLEETIQ_DEPLOY"], "cat-file", "blob",
             f"{REVISION}:harness/mqtt/{name}"], env=env, timeout=10)
        (directory / name).write_bytes(content)

    def docker(operation, *args):
        return run_quiet(
            "Docker " + operation,
            ["docker", "--host", "unix:///var/run/docker.sock", *args],
            env=env, cwd=directory, text=True, timeout=120, stdout=subprocess.PIPE).strip()

    def compose(operation, *args):
        return docker("Compose " + operation, "compose", "--env-file", "/dev/null", "-p", project,
                      "-f", "compose.yaml", *args)

    def require_empty():
        label = "label=com.docker.compose.project=" + project
        for command in (("ps", "-aq"), ("network", "ls", "-q"), ("volume", "ls", "-q")):
            if docker("project inventory " + command[0], *command, "--filter", label):
                raise SystemExit("MQTT project inventory is not empty")

    def check(phase):
        print(f"Checking MQTT {phase}", file=sys.stderr)
        output = subprocess.check_output([binary, address, phase], cwd=directory,
                                         env={"PATH": env["PATH"]}, timeout=60)
        if output != f"MQTT {phase} complete\n".encode():
            raise SystemExit(f"Incomplete MQTT {phase}")

    if docker("Compose version", "compose", "version", "--short").removeprefix("v") != "5.5.1":
        raise SystemExit("Expected Docker Compose 5.5.1")
    require_empty()
    try:
        compose("start keeper", "up", "-d", "keeper")
        address = str(ipaddress.IPv4Address(docker(
            "inspect keeper", "inspect", "--format", "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}",
            compose("find keeper", "ps", "-q", "keeper"))))
        issue(directory, address)
        compose("start broker", "up", "-d", "--wait", "broker")
        check("start")
        compose("stop broker", "stop", "broker")
        compose("check broker persistence", "exec", "-T", "keeper", "test", "-s", "/mosquitto/data/mosquitto.db")
        compose("restart broker", "up", "-d", "--wait", "broker")
        check("resume")
        check("lost")
    finally:
        try:
            compose("cleanup", "down", "--volumes")
            require_empty()
        except BaseException:
            print(f"Cleanup incomplete for {project}", file=sys.stderr)
            raise


if __name__ == "__main__":
    if len(sys.argv) != 2 or not os.getuid() or not os.environ.get("FLEETIQ_DEPLOY"):
        raise SystemExit("Set FLEETIQ_DEPLOY and run as a non-root user with the example binary path")
    os.umask(0o077)
    try:
        with tempfile.TemporaryDirectory(dir="/dev/shm", prefix="mqtt-trial-") as lab:
            qualify(Path(lab), Path(sys.argv[1]).resolve(strict=True))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        raise SystemExit(f"MQTT trial incomplete ({type(error).__name__})") from None
    print("Synthetic MQTT start, restart, resume, lost checkpoint and cleanup passed")
