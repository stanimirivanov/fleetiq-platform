//! One local `SQLx` 0.9.1 fixture sample per process, outside ordinary test runs.

use std::{
    env,
    error::Error,
    panic::{self, AssertUnwindSafe},
    process,
    time::{Duration, Instant},
};

use sqlx::{
    ConnectOptions, Connection, PgPool, Postgres,
    migrate::Migrator,
    testing::{TestArgs, TestSupport},
};

type TestResult = Result<(), Box<dyn Error>>;

/// Time a fresh database and the same setup and assertions as the ordinary test.
///
/// # Errors
///
/// Rejects other targets and propagates setup, scenario and cleanup failures.
/// A failed cleanup can leave the probe database for diagnosis.
///
/// # Panics
///
/// Propagates assertion panics after attempting cleanup.
pub fn measure(
    target: &str,
    migrator: &Migrator,
    setup: impl AsyncFnOnce(&PgPool) -> TestResult,
    body: impl AsyncFnOnce(PgPool) -> TestResult,
) -> TestResult {
    if env::var("DATABASE_URL").as_deref()
        != Ok("postgres://fleetiq:fleetiq-local-only@127.0.0.1:55432/fleetiq")
        || env::var("PGHOSTADDR").as_deref() != Ok("127.0.0.1")
    {
        return Err("fixture measurement requires the disposable local Compose database".into());
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    // SQLx requires a static path and pre-drops its hash. Reserve one per worker.
    let path = format!("probe_{target}::{}", process::id()).leak();
    let args = TestArgs::new(path);
    let start = Instant::now();
    let context = runtime.block_on(Postgres::test_context(&args))?;
    let created = Instant::now();
    let mut owner = None;
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        runtime.block_on(async {
            let mut connection = context.connect_opts.connect().await?;
            migrator.run_direct(None, &mut connection, false).await?;
            connection.close().await?;
            let migrated = Instant::now();
            let pool = owner.insert(context.pool_opts.connect_with(context.connect_opts).await?);
            setup(pool).await?;
            let seeded = Instant::now();
            body(pool.clone()).await?;
            Ok::<_, Box<dyn Error>>((migrated, seeded, Instant::now()))
        })
    }));
    let cleanup = runtime.block_on(async {
        if let Some(pool) = owner {
            tokio::time::timeout(Duration::from_secs(10), pool.close()).await?;
        }
        Postgres::cleanup_test(&context.db_name).await?;
        Ok::<_, Box<dyn Error>>(Instant::now())
    });
    if let Err(error) = &cleanup {
        eprintln!("cleanup failed for {}: {error}", context.db_name);
    }
    let (migrated, seeded, finished) =
        result.unwrap_or_else(|payload| panic::resume_unwind(payload))?;
    let phases = [start, created, migrated, seeded, finished, cleanup?];
    let times = phases
        .array_windows()
        .map(|[before, after]| (*after - *before).as_micros().to_string());
    println!(
        "fixture,probe_{target},{}",
        times.collect::<Vec<_>>().join(",")
    );
    Ok(())
}
