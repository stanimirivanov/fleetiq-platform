//! The internal normaliser time input, independent of catalogue decoding.
use super::*;

#[derive(Debug, PartialEq)]
pub(super) struct Batch {
    time_basis: String,
    t0: i64,
    lo: Option<i64>,
    pub(super) hi: Option<i64>,
    offsets_ms: Vec<i64>,
    sample_ms: Vec<i64>,
}

// Pinned T1-history with its original monotonic origin and frame offsets.
pub(super) async fn history(pool: &PgPool, received: i64) -> Batch {
    resolve(pool, 411, "none", 18_500, None, received, &[0, 2, 4, 6])
        .await
        .unwrap()
}

async fn resolve(
    pool: &PgPool,
    boot: i64,
    clock: &str,
    source: i64,
    age: Option<i64>,
    received: i64,
    offsets: &[i64],
) -> Option<Batch> {
    sqlx::query_as!(
        Batch,
        r#"
        SELECT time_basis AS "time_basis!",
            t0 AS "t0!",
            lo,
            hi,
            offsets_ms AS "offsets_ms!",
            sample_ms AS "sample_ms!"
        FROM ingestion.canrover_batch_time ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
        "#,
        "tenant-a",
        "device-a",
        "demo",
        "CR1-000017",
        boot,
        clock,
        source,
        age,
        received,
        1_798_100_000_000_i64,
        offsets
    )
    .fetch_optional(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn clockless_history_uses_the_next_boot_only_as_a_bound(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let receipt = 1_798_105_690_700;
    assert_eq!(history(&pool, receipt).await.hi, Some(receipt));
    live.commit(delivery(&anchor(), 1_798_105_687_901))
        .await
        .unwrap();
    // Independent tlm-battery-decoded-estimated.json. The next boot
    // starts at 1,798,105,668,000 and cannot date boot 411 precisely.
    assert_eq!(
        history(&pool, receipt).await,
        Batch {
            time_basis: "est".into(),
            t0: 1_798_100_018_500,
            lo: Some(1_798_100_000_000),
            hi: Some(1_798_105_668_000),
            offsets_ms: vec![0, 2, 4, 6],
            sample_ms: vec![
                1_798_100_018_500,
                1_798_100_018_502,
                1_798_100_018_504,
                1_798_100_018_506
            ],
        }
    );
    let clipped = history(&pool, 1_798_100_010_000).await;
    assert_eq!(clipped.hi, Some(1_798_100_010_000));
    assert_eq!(clipped.t0, 1_798_100_009_994);
    assert_eq!(clipped.sample_ms.last(), Some(&1_798_100_010_000));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn before_and_after_sync_preserve_offsets_and_previous_boot_bounds(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let at = 1_798_105_700_000;
    live.commit(delivery(&anchor(), at)).await.unwrap();
    let before = resolve(
        &pool,
        412,
        "none",
        18_500,
        None,
        1_798_105_700_000,
        &[6, 0, 2, 2],
    )
    .await
    .unwrap();
    assert_eq!(
        before,
        Batch {
            time_basis: "anchored".into(),
            t0: 1_798_105_686_500,
            lo: None,
            hi: None,
            offsets_ms: vec![6, 0, 2, 2],
            sample_ms: vec![
                1_798_105_686_506,
                1_798_105_686_500,
                1_798_105_686_502,
                1_798_105_686_502
            ],
        }
    );
    let after = resolve(&pool, 412, "none", 20_000, None, 1_798_105_700_000, &[0])
        .await
        .unwrap();
    assert_eq!(after.t0, 1_798_105_688_000);
    let next = resolve(&pool, 413, "none", 70, None, 1_798_105_700_000, &[])
        .await
        .unwrap();
    assert_eq!(next.time_basis, "est");
    assert_eq!(next.lo, Some(1_798_105_687_600));
    assert_eq!(next.t0, 1_798_105_687_670);
    assert_eq!(next.sample_ms, Vec::<i64>::new());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn validate_the_entire_window_before_adding_any_unsigned_offset(pool: PgPool) {
    let max = 4_102_444_800_000;
    let min = 1_577_836_800_000;
    let full = i64::from(u32::MAX);
    let utc = resolve(&pool, 1, "ntp", max - full, Some(full), max, &[full])
        .await
        .unwrap();
    assert_eq!(utc.time_basis, "utc");
    assert_eq!(utc.sample_ms, [max]);
    let low = resolve(&pool, 1, "gnss", min, Some(0), max, &[0])
        .await
        .unwrap();
    assert_eq!(low.t0, min);
    let monotonic = resolve(&pool, 1, "none", full, None, max, &[full])
        .await
        .unwrap();
    assert_eq!(monotonic.sample_ms, [1_806_689_934_590]);
    for (clock, source, age, received, offset) in [
        ("none", 0, None, 1_798_100_000_005, 6),
        ("none", 0, None, 1_798_099_999_999, 0),
        ("none", full + 1, None, max, 0),
        ("none", 42, Some(0), max, 0),
        ("none", 42, None, max, full + 1),
        ("none", 42, None, max, i64::MAX),
        ("gnss", max, Some(0), max, 1),
        ("ntp", min - 1, Some(0), max, 0),
        ("ntp", min, None, max, 0),
        ("ntp", min, Some(full + 1), max, 0),
        ("ntp", min, Some(0), max, -1),
    ] {
        assert!(
            resolve(&pool, 1, clock, source, age, received, &[0, offset])
                .await
                .is_none()
        );
    }
}
