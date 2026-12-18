"""Time two real SQLx fixtures in a disposable copy of HEAD, outside acceptance."""

import os
from pathlib import Path
import subprocess
import tempfile

# Match sqlx-core 0.9.1's run_test_with_pool and setup_test_db. Never patch
# installed dependencies or the checkout, and keep the original assertions.
START = """
    use sqlx::{ConnectOptions, Connection, Postgres, testing::{TestArgs, TestSupport}};
    use std::time::Instant;

    let start = Instant::now();
    let context = Postgres::test_context(&TestArgs::new(module_path!())).await?;
    let created = Instant::now();
    let mut conn = context.connect_opts.connect().await?;
    fleetiq_postgres::MIGRATOR.run_direct(None, &mut conn, false).await?;
    conn.close().await?;
    let migrated = Instant::now();
    let owner = context.pool_opts.connect_with(context.connect_opts).await?;
    let pool = owner.clone();
"""
END = """
    let finished = Instant::now();
    tokio::time::timeout(std::time::Duration::from_secs(10), owner.close()).await?;
    Postgres::cleanup_test(&context.db_name).await?;
    let cleaned = Instant::now();
    let phases = [start, created, migrated, seeded, finished, cleaned];
    let times = phases.windows(2).map(|p| (p[1] - p[0]).as_micros().to_string());
    println!("fixture,{},{}", module_path!(), times.collect::<Vec<_>>().join(","));
    Ok(())
}
"""


def instrument(path, case, boundary):
    source = path.read_text()
    prefix, marker, rest = source.partition(
        f'#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]\nasync fn {case}('
    )
    signature, opening, rest = rest.partition(") -> Result<(), Box<dyn Error>> {")
    body, closing, suffix = rest.partition("\n    Ok(())\n}")
    if not (marker and opening and closing and signature.strip() == "pool: PgPool,"
            and body.count(boundary) == 1):
        raise SystemExit(f"Review fixture boundaries for {case}")
    body = body.replace(boundary, "let seeded = Instant::now();\n    " + boundary)
    # Dedicated targets avoid reusing regular test executables in a warm Cargo cache.
    target = path.with_name("probe_" + path.name)
    header = "#[tokio::test]\nasync fn fixture_phases() -> Result<(), Box<dyn Error>> {"
    target.write_text(prefix + header + START + body + END + suffix)


def measure(directory):
    archive = subprocess.check_output(["git", "archive", "HEAD"])
    subprocess.run(["tar", "-x", "-C", directory], input=archive, check=True)
    crates = Path(directory) / "crates"
    instrument(crates / "postgres/tests/tenant_catalog.rs",
               "pages_are_deterministic_in_stable_identity_order", "let catalog =")
    instrument(crates / "server/tests/health.rs",
               "readiness_rejects_schema_drift_while_liveness_remains_available", "let router =")
    print("sample,target,create_us,migrate_us,setup_us,body_us,cleanup_us")
    for _ in range(5):
        output = subprocess.check_output([
            "cargo", "test", "--locked", "--all-features",
            "-p", "fleetiq-postgres", "-p", "fleetiq-server",
            "--test", "probe_tenant_catalog", "--test", "probe_health", "--",
            "--exact", "fixture_phases", "--nocapture", "--quiet",
        ], cwd=directory, text=True)
        rows = [line for line in output.splitlines() if line.startswith("fixture,")]
        if len(rows) != 2:
            raise SystemExit("Expected one measurement from each fixture")
        print(*rows, sep="\n", flush=True)


if __name__ == "__main__":
    if os.environ.get("DATABASE_URL") != "postgres://fleetiq:fleetiq-local-only@127.0.0.1:55432/fleetiq":
        raise SystemExit("Use the disposable local Compose database on port 55432")
    with tempfile.TemporaryDirectory() as copy:
        measure(copy)
