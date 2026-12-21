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
    let [migrated, seeded, finished, cleaned] = run_scenario(
        &runtime,
        &context.db_name,
        async {
            let mut connection = context.connect_opts.connect().await?;
            migrator.run_direct(None, &mut connection, false).await?;
            connection.close().await?;
            let migrated = Instant::now();
            let pool = context.pool_opts.connect_with(context.connect_opts).await?;
            Ok((migrated, pool))
        },
        setup,
        body,
        Postgres::cleanup_test(&context.db_name),
    )?;
    let phases = [start, created, migrated, seeded, finished, cleaned];
    let times = phases
        .array_windows()
        .map(|[before, after]| (*after - *before).as_micros().to_string());
    println!(
        "fixture,probe_{target},{}",
        times.collect::<Vec<_>>().join(",")
    );
    Ok(())
}

fn run_scenario(
    runtime: &tokio::runtime::Runtime,
    db_name: &str,
    prepare: impl Future<Output = Result<(Instant, PgPool), Box<dyn Error>>>,
    setup: impl AsyncFnOnce(&PgPool) -> TestResult,
    body: impl AsyncFnOnce(PgPool) -> TestResult,
    drop_database: impl Future<Output = Result<(), sqlx::Error>>,
) -> Result<[Instant; 4], Box<dyn Error>> {
    let mut owner = None;
    let result = panic::catch_unwind(AssertUnwindSafe(|| {
        runtime.block_on(async {
            let (migrated, pool) = prepare.await?;
            let pool = owner.insert(pool);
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
        drop_database.await?;
        Ok::<_, Box<dyn Error>>(Instant::now())
    });
    if let Err(error) = &cleanup {
        eprintln!("cleanup failed for {db_name}: {error}");
    }
    let (migrated, seeded, finished) =
        result.unwrap_or_else(|payload| panic::resume_unwind(payload))?;
    Ok([migrated, seeded, finished, cleanup?])
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::runtime::Builder;

    fn fixture() -> (tokio::runtime::Runtime, PgPool) {
        let runtime = Builder::new_current_thread().enable_all().build().unwrap();
        let pool =
            runtime.block_on(async { PgPool::connect_lazy("postgres://localhost").unwrap() });
        (runtime, pool)
    }

    #[test]
    fn setup_failure_closes_pool_and_cleans_up_without_running_body() {
        let (runtime, pool) = fixture();
        let mut cleaned = false;
        let result = run_scenario(
            &runtime,
            "fixture",
            async { Ok((Instant::now(), pool.clone())) },
            async |_| Err("setup failed".into()),
            async |_| panic!("body ran after setup failure"),
            async {
                assert!(pool.is_closed());
                cleaned = true;
                Ok(())
            },
        );
        assert_eq!(result.unwrap_err().to_string(), "setup failed");
        assert!(cleaned);
    }

    #[test]
    fn assertion_panic_resumes_after_cleanup() {
        let (runtime, pool) = fixture();
        let mut cleaned = false;
        let failure = panic::catch_unwind(AssertUnwindSafe(|| {
            run_scenario(
                &runtime,
                "fixture",
                async { Ok((Instant::now(), pool.clone())) },
                async |_| Ok(()),
                async |_| panic!("unexpected tenant"),
                async {
                    assert!(pool.is_closed());
                    cleaned = true;
                    Ok(())
                },
            )
        }));
        assert!(cleaned);
        assert_eq!(
            failure.unwrap_err().downcast_ref::<&str>(),
            Some(&"unexpected tenant")
        );
    }

    #[test]
    fn failed_cleanup_rejects_the_sample_and_a_fresh_run_can_succeed() {
        let run = |cleanup| {
            let (runtime, pool) = fixture();
            run_scenario(
                &runtime,
                "fixture",
                async { Ok((Instant::now(), pool)) },
                async |_| Ok(()),
                async |_| Ok(()),
                async { cleanup },
            )
        };
        let error = run(Err(sqlx::Error::Protocol("drop failed".into()))).unwrap_err();
        assert!(error.to_string().contains("drop failed"));
        run(Ok(())).unwrap();
    }
}
