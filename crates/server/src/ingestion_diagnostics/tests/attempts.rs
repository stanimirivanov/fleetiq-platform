//! Exercise operations.read against the same accepted message and recovery fixtures.
use super::*;
use crate::work_recovery::tests::{command, grant, send};
use fleetiq_ingestion::{ReplayEffects, ReplayRepository};
use fleetiq_postgres::PostgresReplayRepository;
use std::time::Duration;

const PATH: &str = "/api/v1/tenants/tenant-a/work-diagnostics/replay-attempts?message_id=m";

async fn get_attempts(app: &Router, path: &str, token: bool) -> (StatusCode, Value) {
    let response = app.clone().oneshot(request(path, token)).await.unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 8192).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    if status == StatusCode::OK {
        let spec: Value = serde_json::from_str(include_str!(
            "../../../../../contracts/http/dist/openapi.json"
        ))
        .unwrap();
        let schema =
            json!({"components":spec["components"],"$ref":"#/components/schemas/ReplayAttempts"});
        assert!(
            jsonschema::validator_for(&schema).unwrap().is_valid(&body),
            "{body}"
        );
    } else {
        assert!(body.get("attempts").is_none());
    }
    (status, body)
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn attempts_require_current_independent_access_before_discovery_and_release(pool: PgPool) {
    let app = setup(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    repo.enqueue(&replay_work()).await.unwrap().unwrap();
    let _lease = repo.claim().await.unwrap().unwrap();
    let invalid = format!("{PATH}&message_id=m");
    assert_eq!(
        get_attempts(&app, PATH, false).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        get_attempts(&app, &invalid, true).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get_attempts(&app, PATH, true).await.0,
        StatusCode::FORBIDDEN
    );
    grant(&pool).await;
    assert_eq!(
        get_attempts(&app, &invalid, true).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        get_attempts(&app, &format!("{PATH}&raw=1"), true).await.0,
        StatusCode::BAD_REQUEST
    );
    let other = PATH.replace("tenant-a", "tenant-b");
    assert_eq!(
        get_attempts(&app, &other, true).await.0,
        StatusCode::FORBIDDEN
    );
    sqlx::query!("INSERT INTO identity.tenant_action_grants VALUES ( 'tenant-b', 'operator-a', 'operations.read')")
        .execute(&pool).await.unwrap();
    let absent = get_attempts(&app, &format!("{PATH}%2Fother"), true).await;
    assert_eq!(absent.0, StatusCode::NOT_FOUND);
    assert_eq!(get_attempts(&app, &other, true).await, absent);
    let (status, value) = get_attempts(&app, PATH, true).await;
    assert_eq!(status, StatusCode::OK);
    let attempt = &value["attempts"][0];
    assert_eq!(attempt["generation"], "1");
    assert!(attempt["closed_at_ms"].is_null());
    assert!(attempt["worker_elapsed_us"].is_null());
    let app = crate::work_diagnostics::router(
        pool.clone(),
        RevokeOnRelease {
            action: "operations.read",
            pool,
            read_started: std::sync::atomic::AtomicBool::new(false),
        },
    );
    assert_eq!(
        get_attempts(&app, PATH, true).await.0,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn recovery_fences_are_not_attempts_and_only_the_latest_sixteen_are_visible(pool: PgPool) {
    let app = setup(&pool).await;
    grant(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    repo.enqueue(&replay_work()).await.unwrap().unwrap();
    for cycle in 0..5 {
        for attempt in 1..=3 {
            let lease = repo.claim().await.unwrap().unwrap();
            assert_eq!(lease.generation, cycle * 4 + attempt);
            expire(&pool).await;
        }
        let retry = command("retry", cycle * 4 + 3, json!({"id":"m"}));
        assert_eq!(
            send(&app, "replay", &format!("retry-{cycle}"), retry)
                .await
                .0,
            StatusCode::OK
        );
    }
    let stale = repo.claim().await.unwrap().unwrap();
    expire(&pool).await;
    let winner = repo.claim().await.unwrap().unwrap();
    assert_eq!(winner.generation, 22);
    let (batch, state) = ReplayEffects {
        outputs: vec![],
        state: vec![1],
    }
    .batch(&winner.work)
    .unwrap();
    assert!(!repo.complete(&stale, &batch, &state).await.unwrap());
    assert!(
        repo.complete_measured(&winner, &batch, &state, Some(Duration::from_nanos(1999)))
            .await
            .unwrap()
    );
    assert!(repo.complete(&winner, &batch, &state).await.unwrap());
    let (status, value) = get_attempts(&app, PATH, true).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(value["truncated"], true);
    let rows = value["attempts"].as_array().unwrap();
    assert_eq!(rows.len(), 16);
    let generations: Vec<_> = rows
        .iter()
        .map(|row| row["generation"].as_str().unwrap())
        .collect();
    assert_eq!(
        generations,
        [
            "22", "21", "19", "18", "17", "15", "14", "13", "11", "10", "9", "7", "6", "5", "3",
            "2"
        ]
    );
    assert_eq!(rows[0]["outcome"], "completed");
    assert_eq!(rows[0]["worker_elapsed_us"], "1");
    assert!(rows[0]["database_elapsed_ms"].is_string());
    for row in &rows[1..] {
        assert!(row["outcome"].is_null());
        assert!(row["database_elapsed_ms"].is_null());
        assert!(row["worker_elapsed_us"].is_null());
    }
}

async fn expire(pool: &PgPool) {
    sqlx::query!("UPDATE ingestion.replay_work SET lease_until_ms = 0")
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn legacy_and_backwards_clock_do_not_manufacture_elapsed_time(pool: PgPool) {
    let app = setup(&pool).await;
    grant(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    repo.enqueue(&replay_work()).await.unwrap().unwrap();
    sqlx::query!(
        "UPDATE ingestion.replay_work SET generation = 1, attempts = 1, lease_until_ms = 0"
    )
    .execute(&pool)
    .await
    .unwrap();
    let (_, legacy) = get_attempts(&app, PATH, true).await;
    assert_eq!(legacy["attempts"], json!([]));
    assert_eq!(legacy["truncated"], false);
    sqlx::query!(
        r"
        INSERT INTO ingestion.replay_attempts (
            tenant_id,
            message_id,
            generation,
            claimed_at_ms,
            closed_at_ms,
            outcome)
        VALUES (
            'tenant-a',
            'm',
            1,
            200,
            100,
            'poisoned')
        "
    )
    .execute(&pool)
    .await
    .unwrap();
    let (_, skew) = get_attempts(&app, PATH, true).await;
    let row = &skew["attempts"][0];
    assert_eq!(row["closed_at_ms"], "100");
    assert!(row["database_elapsed_ms"].is_null());
    assert!(row["worker_elapsed_us"].is_null());
    assert!(
        sqlx::query!("UPDATE ingestion.replay_attempts SET closed_at_ms = 300")
            .execute(&pool)
            .await
            .is_err()
    );
    let lease = repo.claim().await.unwrap().unwrap();
    assert!(
        repo.poison_measured(&lease, Some(Duration::from_micros(12)))
            .await
            .unwrap()
    );
    let (_, poisoned) = get_attempts(&app, PATH, true).await;
    assert_eq!(poisoned["attempts"][0]["outcome"], "poisoned");
    assert_eq!(poisoned["attempts"][0]["worker_elapsed_us"], "12");
}
