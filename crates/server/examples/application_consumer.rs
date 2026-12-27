//! One bounded drain of the synthetic application drill. No broker configuration.
use fleetiq_domain::TenantId;
use fleetiq_server::CanroverConsumer;
use sqlx::postgres::PgConnectOptions;
use std::{env, error::Error, process::ExitCode};

async fn drain() -> Result<(), Box<dyn Error>> {
    let database: PgConnectOptions = env::var("DATABASE_URL")?.parse()?;
    if !matches!(database.get_host(), "127.0.0.1" | "localhost")
        || !database
            .get_database()
            .is_some_and(|db| db.starts_with("mqtt_") && db == database.get_username())
    {
        return Err("expected disposable application role".into());
    }
    let consumer = CanroverConsumer::open(database, TenantId::new("tenant-a")?).await?;
    for _ in 0..5 {
        if !consumer.consume_one().await? {
            return Ok(());
        }
    }
    Err("unexpected extra work".into())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match drain().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
