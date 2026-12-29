//! Synthetic storage and plan probe. Timing and WAL are reported, never test thresholds.
use super::{PgPool, PostgresReplayRepository, ReplayRepository, seed};

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn replay_attempts_seek_the_newest_seventeen_and_report_incremental_writes(pool: PgPool) {
    let repo = PostgresReplayRepository::new(pool.clone());
    repo.enqueue(&seed(&pool).await).await.unwrap().unwrap();
    let writes = sqlx::query_scalar::<_, String>(indoc::indoc! { r"
        EXPLAIN (ANALYZE,
            BUFFERS,
            WAL,
            COSTS OFF) INSERT INTO ingestion.replay_attempts (
            tenant_id,
            message_id,
            generation,
            claimed_at_ms)
        SELECT 'tenant-a',
            'message-1',
            n,
            1000
        FROM generate_series(1, 2048) AS t (n)
        " })
    .fetch_all(&pool)
    .await
    .unwrap()
    .join("\n");
    let updates = sqlx::query_scalar::<_, String>(indoc::indoc! { r"
        EXPLAIN (ANALYZE,
            BUFFERS,
            WAL,
            COSTS OFF) UPDATE
            ingestion.replay_attempts
        SET closed_at_ms = 1010,
            worker_elapsed_us = 3000,
            outcome = 'completed'
        WHERE outcome IS NULL
        " })
    .fetch_all(&pool)
    .await
    .unwrap()
    .join("\n");
    sqlx::query("ANALYZE ingestion.replay_attempts")
        .execute(&pool)
        .await
        .unwrap();
    let bytes: i64 =
        sqlx::query_scalar("SELECT pg_total_relation_size('ingestion.replay_attempts')")
            .fetch_one(&pool)
            .await
            .unwrap();
    let plan = sqlx::query_scalar::<_, String>(concat!(
        "EXPLAIN (ANALYZE, COSTS OFF) ",
        include_str!("../../src/work_diagnostics/replay-attempts.sql")
    ))
    .bind("tenant-a")
    .bind("message-1")
    .fetch_all(&pool)
    .await
    .unwrap()
    .join("\n");
    println!(
        "2048 synthetic claims and closes, {bytes} bytes including index and dead tuples\n{writes}\n{updates}\n{plan}"
    );
    assert!(
        plan.contains("Index Scan Backward using replay_attempts_pkey"),
        "{plan}"
    );
    assert!(plan.contains("rows=17") && plan.contains("Limit"), "{plan}");
    assert!(!plan.contains("Seq Scan on replay_attempts"), "{plan}");
}
