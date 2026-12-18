"""Opt-in comparison of two SQLx fixtures on disposable local PostgreSQL."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import json
import os
from pathlib import Path
import signal
import subprocess
import tempfile
from time import monotonic
from uuid import uuid4


LOCAL = "postgres://fleetiq:fleetiq-local-only@127.0.0.1:55432/fleetiq"
DUMP_KEY = uuid4().hex
CANCELLED = None


def cancel(signum, _frame):
    # Defer interruption until CREATE is acknowledged and try/finally owns the DB.
    global CANCELLED
    CANCELLED = signum


def checkpoint():
    if CANCELLED:
        raise SystemExit(128 + CANCELLED)


def run(*args, **kwargs):
    # Terminal interrupts go to the supervisor. Drain children before cleanup.
    return subprocess.check_output(args, start_new_session=True, **kwargs)


def sql(db, statement):
    return run("psql", "-XAtq", "-v", "ON_ERROR_STOP=1", "-d", db,
               "-c", statement, text=True).strip()


@contextmanager
def database(source="template1"):
    checkpoint()
    name = "pilot_" + uuid4().hex
    print(f"create {name} from {source}", flush=True)
    sql("fleetiq", f"CREATE DATABASE {name} TEMPLATE {source}")
    try:
        checkpoint()
        yield name
    finally:
        sql("fleetiq", f"DROP DATABASE {name}")
        if sql("fleetiq", f"SELECT datname FROM pg_database WHERE datname = '{name}'"):
            raise RuntimeError(f"database leaked: {name}")


CASES = {
    "tenant_catalog": ("postgres", "pages_are_deterministic_in_stable_identity_order"),
    "health": ("server", "readiness_rejects_schema_drift_while_liveness_remains_available"),
}

WRAPPER = """
#[tokio::test]
async fn pilot_migrate() -> Result<(), Box<dyn Error>> {
    use sqlx::Connection;
    let mut conn = sqlx::PgConnection::connect(&std::env::var("DATABASE_URL")?).await?;
    fleetiq_postgres::MIGRATOR.run_direct(None, &mut conn, false).await?;
    conn.close().await?;
    Ok(())
}

#[tokio::test]
async fn pilot_fixture() -> Result<(), Box<dyn Error>> {
    let owner = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .idle_timeout(std::time::Duration::from_secs(1))
        .connect(&std::env::var("DATABASE_URL")?).await?;
    let result = CASE(owner.clone()).await;
    tokio::time::timeout(std::time::Duration::from_secs(10), owner.close()).await?;
    result
}
"""


def build(directory):
    run("tar", "-x", "-C", directory, input=run("git", "archive", "HEAD"))
    command = ["cargo", "test", "--locked", "--all-features", "--no-run",
               "--message-format=json-render-diagnostics"]
    for target, (package, case) in CASES.items():
        path = Path(directory) / f"crates/{package}/tests/{target}.rs"
        code = path.read_text()
        marker = f'#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]\nasync fn {case}('
        if code.count(marker) != 1:
            raise RuntimeError(f"review SQLx fixture: {case}")
        wrapper = WRAPPER.replace("CASE", case)
        path.with_name("pilot_" + path.name).write_text(
            code.replace(marker, wrapper + f"\nasync fn {case}("))
        command.extend(["-p", f"fleetiq-{package}", "--test", f"pilot_{target}"])
    messages = run(*command, cwd=directory, text=True)
    binaries = {m["target"]["name"].removeprefix("pilot_"): m["executable"]
                for m in map(json.loads, messages.splitlines()) if m.get("executable")
                and m["target"]["name"].startswith("pilot_")}
    if binaries.keys() != CASES.keys():
        raise RuntimeError("expected both pilot test binaries")
    return binaries


def fixture(binary, name, test="pilot_fixture"):
    checkpoint()
    url = LOCAL.rsplit("/", 1)[0] + "/" + name
    try:
        output = run(binary, "--exact", test, text=True, env=dict(os.environ, DATABASE_URL=url))
    except subprocess.CalledProcessError as error:
        print(error.stdout, flush=True)
        raise
    if f"test {test} ... ok" not in output:
        raise RuntimeError(f"test missing: {test}")


def migrate(binaries, name):
    # Both targets embed the same fleetiq_postgres::MIGRATOR, so either can run migrations.
    fixture(binaries["health"], name, "pilot_migrate")


def snapshot(name):
    # Include object definitions, owners, grants, seed rows and sequence state.
    # A job-specific restrict key makes the two local dumps comparable. Never restore them.
    dump = run("pg_dump", f"--restrict-key={DUMP_KEY}", "--exclude-table-data=public._sqlx_migrations",
               "-d", name)
    catalog = sql(name, """
        SELECT version, description, success, encode(checksum, 'hex')
        FROM public._sqlx_migrations ORDER BY version;
        SELECT pg_get_userbyid(datdba), datacl, encoding, datcollate, datctype, datconnlimit
        FROM pg_database WHERE datname = current_database();
        SELECT setrole::regrole, setconfig FROM pg_db_role_setting
        WHERE setdatabase = (SELECT oid FROM pg_database WHERE datname = current_database())
        ORDER BY setrole;
        SELECT extname, extversion, extnamespace::regnamespace, extowner::regrole
        FROM pg_extension ORDER BY extname;
    """)
    return dump, catalog


def verify(binaries, source, fail_fixture):
    with database() as fresh:
        migrate(binaries, fresh)
        expected = snapshot(fresh)
    if snapshot(source) != expected:
        raise RuntimeError("template differs from fresh migration")
    with database(source) as pages, database(source) as health:
        if snapshot(pages) != expected or snapshot(health) != expected:
            raise RuntimeError("clone differs from fresh migration")
        if fail_fixture:
            sql(pages, "INSERT INTO metadata.tenants (tenant_id, is_active) VALUES ('tenant-z', true)")
        fixture(binaries["tenant_catalog"], pages)
        if fail_fixture:
            raise RuntimeError("expected duplicate tenant to fail the fixture")
        fixture(binaries["health"], health)
        state = """
            SELECT (SELECT count(*) FROM metadata.tenants),
                   (SELECT count(*) FROM identity.actors),
                   (SELECT checksum = decode('00', 'hex')
                    FROM public._sqlx_migrations WHERE version = 1)
        """
        if sql(pages, state) != "3|1|f" or sql(health, state) != "0|0|t":
            raise RuntimeError("fixture writes crossed database boundaries")
        if snapshot(pages)[0] == expected[0] or snapshot(health)[1] == expected[1]:
            raise RuntimeError("snapshot missed seed or checksum drift")
    with database(source) as later:
        if snapshot(later) != expected:
            raise RuntimeError("fixture writes survived recloning")
    print("parity and isolation passed", flush=True)


def trial(binaries, source, workers):
    def execute(binary):
        start = monotonic()
        with database(source) as name:
            if source == "template1":
                migrate(binaries, name)
            provisioned = monotonic()
            fixture(binary, name)
        return provisioned - start

    start = monotonic()
    with ThreadPoolExecutor(max_workers=workers) as pool:
        costs = list(pool.map(execute, [binaries[target] for target in CASES] * 4))
    checkpoint()
    mode = "fresh" if source == "template1" else "clone"
    print(f"{mode} workers={workers} elapsed={monotonic() - start:.3f} "
          f"provision_s={','.join(f'{cost:.3f}' for cost in costs)}", flush=True)


def pilot(binaries, fail_fixture):
    start = monotonic()
    with database() as source:
        migrate(binaries, source)
        print(f"prepare_s={monotonic() - start:.3f}", flush=True)
        start = monotonic()
        verify(binaries, source, fail_fixture)
        print(f"verify_s={monotonic() - start:.3f}", flush=True)
        for workers in (1, 4):
            for mode in ("template1", source, source, "template1", "template1", source):
                trial(binaries, mode, workers)
        start = monotonic()
    print(f"teardown_s={monotonic() - start:.3f}")
    checkpoint()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fail-fixture", action="store_true",
                        help="force a duplicate tenant to exercise failure cleanup")
    args = parser.parse_args()
    if os.environ.get("DATABASE_URL") != LOCAL:
        raise SystemExit("Use the disposable local Compose database on port 55432")
    # libpq can override the address independently of PGHOST.
    for key in list(os.environ):
        if key.startswith("PG"):
            del os.environ[key]
    os.environ.update(PGHOST="127.0.0.1", PGPORT="55432", PGUSER="fleetiq",
                      PGPASSWORD="fleetiq-local-only")
    signal.signal(signal.SIGINT, cancel)
    signal.signal(signal.SIGTERM, cancel)
    with tempfile.TemporaryDirectory() as copy:
        pilot(build(copy), args.fail_fixture)
