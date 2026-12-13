//! Exercise the real checked-schema command, durable effects and graceful stop.
use sqlx::{ConnectOptions, PgPool};
use std::{error::Error, process::Stdio, time::Duration};
use tokio::process::Command;

fn analytics_worker_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_fleetiq-server"));
    command
        .arg("analytics-worker")
        .env_remove("DATABASE_URL")
        .env_remove("FLEETIQ_CALCULATOR_SCHEDULE_FILE")
        .kill_on_drop(true);
    command
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn analytics_worker_consumes_selected_rules_without_starting_delivery(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    sqlx::raw_sql(include_str!(
        "../../postgres/tests/property_history/topology.sql"
    ))
    .execute(&pool)
    .await?;
    sqlx::raw_sql(include_str!("alert_worker/seed.sql"))
        .execute(&pool)
        .await?;
    let mut child = analytics_worker_command()
        .env(
            "DATABASE_URL",
            pool.connect_options().to_url_lossy().as_str(),
        )
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            assert!(
                child.try_wait()?.is_none(),
                "worker exited before consuming evidence"
            );
            let ready: bool = sqlx::query_scalar!(
                r#"
                SELECT EXISTS (
                        SELECT 1
                        FROM analytics.alert_notification_intents) AS "exists!"
                "#
            )
            .fetch_one(&pool)
            .await?;
            if ready {
                break;
            }
            tokio::task::yield_now().await;
        }
        Ok::<(), Box<dyn Error>>(())
    })
    .await??;
    let pid = child.id().ok_or("worker already exited")?.to_string();
    assert!(
        tokio::process::Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .await?
            .success()
    );
    let status = tokio::time::timeout(Duration::from_secs(5), child.wait()).await??;
    assert!(status.success());
    let state: (String, i64, i64) = sqlx::query_as(indoc::indoc! { r"
        SELECT phase,
            (
                SELECT count(*)
                FROM analytics.alert_transitions),
            (
                SELECT count(*)
                FROM analytics.alert_notification_intents)
        FROM analytics.alert_lifecycles
        " })
    .fetch_one(&pool)
    .await?;
    assert_eq!(state, ("firing".into(), 1, 1));
    Ok(())
}

#[tokio::test]
async fn analytics_worker_configuration_failures_have_bounded_messages()
-> Result<(), Box<dyn Error>> {
    let mut retired_schedule = analytics_worker_command();
    retired_schedule.env("FLEETIQ_CALCULATOR_SCHEDULE_FILE", "fixture-schedule");
    let mut invalid_url = analytics_worker_command();
    invalid_url.env("DATABASE_URL", "invalid database URL");

    for (mut command, expected) in [
        (
            retired_schedule,
            "schedule files retired; use calculator configuration API\n",
        ),
        (
            analytics_worker_command(),
            "database configuration required\n",
        ),
        (invalid_url, "calculator database unavailable\n"),
    ] {
        let output = tokio::time::timeout(Duration::from_secs(5), command.output()).await??;
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(output.stderr, expected.as_bytes());
    }
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn analytics_worker_schema_failure_has_a_bounded_message(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    let output = tokio::time::timeout(
        Duration::from_secs(5),
        analytics_worker_command()
            .env(
                "DATABASE_URL",
                pool.connect_options().to_url_lossy().as_str(),
            )
            .output(),
    )
    .await??;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stderr, b"calculator schema incompatible\n");
    Ok(())
}
