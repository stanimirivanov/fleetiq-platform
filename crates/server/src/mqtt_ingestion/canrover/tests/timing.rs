//! FMS §4.7.5. Independent device examples through the durable callback.
use super::*;

// Pinned examples/evt-clock-anchor.json as deterministic CBOR. Boot
// 412, m = 19,600, t = 1,798,105,687,600. Publication is 300 ms later.
fn anchor() -> Vec<u8> {
    hex(include_str!("../../../../../canrover/tests/fixtures/anchor.hex").trim())
}

async fn timeline(pool: &PgPool) -> Vec<(i64, i64, String, Option<i64>)> {
    sqlx::query_as(indoc::indoc! { r"
        SELECT boot,
            ring_sequence,
            time_basis,
            acquisition_ms
        FROM ingestion.canrover_acquisition_times
        WHERE tenant_id = 'tenant-a'
            AND device_asset_id = 'device-a'
            AND org = 'demo'
            AND did = 'CR1-000017'
        ORDER BY acquisition_ms NULLS LAST,
            boot,
            ring_sequence,
            ring
    " })
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn late_anchor_resolves_the_original_boot_without_an_application_rewrite(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let first = boot("publish_cbor_hex");
    let at = 1_798_105_687_901;
    let (_, ack) = live.commit(delivery(&first, at)).await.unwrap();
    assert_eq!(ack.unwrap(), expected_ack());
    let app = CanroverConsumer::open(
        (*pool.connect_options()).clone(),
        TenantId::new("tenant-a").unwrap(),
    )
    .await
    .unwrap();
    assert!(app.consume_one().await.unwrap());
    assert_eq!(timeline(&pool).await, [(412, 1129, "unknown".into(), None)]);
    let (_, ack) = live.commit(delivery(&anchor(), at + 1)).await.unwrap();
    assert!(ack.unwrap().windows(8).any(|s| s == b"accepted"));
    let expected = [
        (412, 1129, "anchored".into(), Some(1_798_105_668_850)),
        (412, 1130, "utc".into(), Some(1_798_105_687_600)),
    ];
    assert_eq!(timeline(&pool).await, expected);
    assert!(app.consume_one().await.unwrap());
    let (_, ack) = live
        .commit(delivery(&journal_replay(), at + 2))
        .await
        .unwrap();
    assert_eq!(ack.unwrap(), expected_ack());
    assert!(!app.consume_one().await.unwrap());
    assert_eq!(timeline(&pool).await, expected);
}

mod batches;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn skew_requires_a_good_link_and_more_than_five_minutes_in_either_direction(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let at = 1_798_105_987_800;
    live.commit(delivery(&boot("publish_cbor_hex"), at))
        .await
        .unwrap();
    live.commit(delivery(&journal_replay(), at + 100))
        .await
        .unwrap();
    let first: (i64, i64, Option<bool>, Option<bool>, Option<i64>) =
        sqlx::query_as(indoc::indoc! { r"
            SELECT published_at_ms,
                received_at_ms,
                ingestion.canrover_clock_suspect (published_at_ms, received_at_ms, TRUE),
                ingestion.canrover_clock_suspect (published_at_ms, received_at_ms, FALSE),
                acquisition_ms
            FROM ingestion.canrover_acquisition_times
            WHERE tenant_id = 'tenant-a'
        " })
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        first,
        (
            1_798_105_687_800,
            1_798_105_987_800,
            Some(false),
            None,
            None
        )
    );
    for (delta, good, expected) in [
        (-300_001, true, Some(true)),
        (-300_000, true, Some(false)),
        (300_000, true, Some(false)),
        (300_001, true, Some(true)),
        (300_001, false, None),
    ] {
        let actual: Option<bool> =
            sqlx::query_scalar("SELECT ingestion.canrover_clock_suspect ($1, $2, $3)")
                .bind(1_798_105_687_800_i64 + delta)
                .bind(1_798_105_687_800_i64)
                .bind(good)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(actual, expected);
    }
}

fn with_sequence(mut bytes: Vec<u8>, sequence: u16) -> Vec<u8> {
    let pos = bytes.windows(4).position(|s| s == b"bsq\x19").unwrap();
    bytes[pos + 4..pos + 6].copy_from_slice(&sequence.to_be_bytes());
    bytes
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn alarm_and_diagnostic_keep_unknown_times_until_their_own_recovered_anchor(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let mut next = boot("publish_cbor_hex");
    next[5] = 0x9d; // Boot 413. Same sequence as the diagnostic on T.
    for (topic, bytes) in [
        (EVENT, next.as_slice()),
        ("fms/v1/demo/dev/CR1-000017/alm", alarms::CLEAR),
        ("fms/v1/demo/dev/CR1-000017/diag", application::COUNTERS),
    ] {
        let (_, ack) = live
            .commit(Delivery {
                topic,
                ..delivery(bytes, 1_798_105_700_000)
            })
            .await
            .unwrap();
        assert!(ack.unwrap().windows(8).any(|s| s == b"accepted"));
    }
    assert_eq!(
        timeline(&pool).await,
        [
            (412, 1129, "unknown".into(), None),
            (412, 1132, "unknown".into(), None),
            (413, 1129, "unknown".into(), None),
        ]
    );
    let stable = fleetiq_canrover::StableBytes::from_publication(&anchor()).unwrap();
    let recovery = with_sequence(recovery::wrap(stable.as_bytes(), false), 1130);
    let at = 1_798_105_700_001;
    let (_, ack) = live
        .commit(Delivery {
            topic: "fms/v1/demo/dev/CR1-000017/recover",
            ..delivery(&recovery, at)
        })
        .await
        .unwrap();
    let (_, repeat) = live.commit(delivery(&anchor(), at + 1)).await.unwrap();
    assert_eq!(ack.unwrap(), repeat.unwrap());
    let first: (Option<i64>, Option<bool>, String, i64) = sqlx::query_as(indoc::indoc! { r"
        SELECT published_at_ms,
            ingestion.canrover_clock_suspect (published_at_ms, received_at_ms, TRUE),
            clock_source,
            clock_age_seconds
        FROM ingestion.canrover_acquisition_times
        WHERE tenant_id = 'tenant-a'
            AND ring_sequence = 1130
    " })
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(first, (None, None, "gnss".into(), 1));
    assert_eq!(
        timeline(&pool).await,
        [
            (412, 1129, "anchored".into(), Some(1_798_105_669_024)),
            (412, 1132, "anchored".into(), Some(1_798_105_669_024)),
            (412, 1130, "utc".into(), Some(1_798_105_687_600)),
            (413, 1129, "unknown".into(), None),
        ]
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn reissued_anchors_agree_by_origin_and_conflicts_do_not_pick_an_arrival(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let at = 1_798_105_700_000;
    for bytes in [
        with_sequence(anchor(), 1134),
        anchor(),
        anchor(),
        boot("publish_cbor_hex"),
    ] {
        live.commit(delivery(&bytes, at)).await.unwrap();
    }
    assert_eq!(
        timeline(&pool).await,
        [
            (412, 1129, "anchored".into(), Some(1_798_105_668_850)),
            (412, 1130, "utc".into(), Some(1_798_105_687_600)),
            (412, 1134, "utc".into(), Some(1_798_105_687_600)),
        ]
    );
    let mut conflict = with_sequence(anchor(), 1135);
    let pos = conflict
        .windows(5)
        .position(|s| s == b"am\x19L\x90")
        .unwrap();
    conflict[pos + 4] += 1;
    // A conflicting copy of an existing key is quarantined and powerless.
    let duplicate = with_sequence(conflict.clone(), 1130);
    let (_, ack) = live.commit(delivery(&duplicate, at)).await.unwrap();
    assert!(ack.unwrap().windows(11).any(|s| s == b"quarantined"));
    assert_eq!(timeline(&pool).await[0].3, Some(1_798_105_668_850));
    live.commit(delivery(&conflict, at)).await.unwrap();
    assert_eq!(
        timeline(&pool).await,
        [
            (412, 1130, "utc".into(), Some(1_798_105_687_600)),
            (412, 1134, "utc".into(), Some(1_798_105_687_600)),
            (412, 1135, "utc".into(), Some(1_798_105_687_600)),
            (412, 1129, "unknown".into(), None),
        ]
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn identical_registered_device_and_boot_in_another_tenant_supply_no_clock(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let channel = RegisteredIdentityChannel {
        tenant_id: TenantId::new("tenant-b").unwrap(),
        channel_id: mapping.route.route.channel_id.clone(),
        authority: Some(mapping.authority.clone()),
        selection: mapping.route.route.selection.clone().unwrap(),
    };
    seed_second(&pool, &channel).await;
    let claim = DeviceIdentityClaim::new("canrover".into(), "CR1-000017".into()).unwrap();
    let mut second = mapping.clone();
    second.route = PostgresProtocolRoutingRepository::new(pool.clone())
        .resolve(&channel, &claim)
        .await
        .unwrap()
        .unwrap();
    let mut a = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut b = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut first = application_connection(&pool, &mut a, &mapping, &policy).await;
    let mut other = application_connection(&pool, &mut b, &second, &policy).await;
    let at = 1_798_105_700_000;
    other.commit(delivery(&anchor(), at)).await.unwrap();
    first
        .commit(delivery(&boot("publish_cbor_hex"), at))
        .await
        .unwrap();
    assert_eq!(timeline(&pool).await, [(412, 1129, "unknown".into(), None)]);
    assert_eq!(
        batches::history(&pool, 1_798_105_700_000).await.hi,
        Some(1_798_105_700_000)
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn database_rejects_partial_pairs_and_inconsistent_source_quality(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    live.commit(delivery(&anchor(), 1_798_105_700_000))
        .await
        .unwrap();
    for invalid in [
        serde_json::json!({"anchor_t": null}),
        serde_json::json!({"anchor_m": 4_294_967_296_i64}),
        serde_json::json!({"source_ms": 4_102_444_800_001_i64}),
        serde_json::json!({"clock_age_seconds": null}),
        serde_json::json!({"clock_source": "none"}),
        serde_json::json!({"published_at_ms": -1}),
    ] {
        let rejected = sqlx::query!(
            r"
            INSERT INTO ingestion.canrover_events
            SELECT (jsonb_populate_record(e, $1)).*
            FROM ingestion.canrover_events e
            WHERE tenant_id = 'tenant-a'
            ",
            invalid
        )
        .execute(&pool)
        .await
        .unwrap_err();
        assert_eq!(
            rejected.as_database_error().unwrap().constraint(),
            Some("ck_canrover_acquisition")
        );
    }
}

mod custody;
