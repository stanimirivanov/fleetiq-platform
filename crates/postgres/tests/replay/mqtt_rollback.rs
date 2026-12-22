//! Opt-in two-build drill. Both workers use the real compiled replay fingerprint.
use super::mqtt::{A, ID_A, complete_once};
use super::mqtt_fixture::{binding, resolve};
use super::*;
use fleetiq_protocol_sdk::replay_wire::replay_fingerprint;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
#[ignore = "requires a second replay test binary, see protocol-replay.md"]
async fn rollback_resumes_the_original_event(pool: PgPool) {
    let b = binding(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    let first = repo
        .accept_mqtt(&b, A, UnixTimeMillis::new(100))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.id().as_str(), ID_A);
    assert_eq!(first.execution(), &replay_fingerprint());
    let child = std::process::Command::new(std::env::var_os("MQTT_UPGRADE_BINARY").unwrap())
        .args([
            "--ignored",
            "--exact",
            "mqtt_rollback::incompatible_worker",
            "--nocapture",
        ])
        .env(
            "MQTT_DRILL_DATABASE",
            pool.connect_options().get_database().unwrap(),
        )
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "upgrade worker failed: {}",
        String::from_utf8_lossy(&child.stderr)
    );
    let expected = format!("confirmed without claiming {:?}", first.execution());
    assert!(String::from_utf8_lossy(&child.stdout).contains(&expected));
    complete_once(&pool, &b, A, ID_A, 100).await;
    let retry = repo
        .accept_mqtt(&b, A, UnixTimeMillis::new(300))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retry.id(), first.id());
    assert_eq!(retry.execution(), first.execution());
    assert_eq!(retry.received_at(), first.received_at());
    assert!(repo.claim().await.unwrap().is_none());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ingestion.decoded_observations")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
}

#[tokio::test]
#[ignore = "invoked by rollback_resumes_the_original_event in the other build"]
async fn incompatible_worker() {
    let options = std::env::var("DATABASE_URL")
        .unwrap()
        .parse::<sqlx::postgres::PgConnectOptions>()
        .unwrap();
    let database = std::env::var("MQTT_DRILL_DATABASE").unwrap();
    assert!(database.starts_with("_sqlx_test"));
    let pool = PgPool::connect_with(options.database(&database))
        .await
        .unwrap();
    let b = resolve(&pool, "tenant-a").await;
    let repo = PostgresReplayRepository::new(pool);
    let retry = repo
        .accept_mqtt(&b, A, UnixTimeMillis::new(200))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retry.id().as_str(), ID_A);
    assert_eq!(retry.received_at().get(), 100);
    assert_ne!(retry.execution(), &replay_fingerprint());
    assert!(repo.claim().await.unwrap().is_none());
    println!("confirmed without claiming {:?}", retry.execution());
}
