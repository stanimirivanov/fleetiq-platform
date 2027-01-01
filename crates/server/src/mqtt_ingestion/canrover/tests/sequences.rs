//! Independent synthetic CBOR traces at the commissioned subscriber boundary.
use super::*;

const STATUS: &str = "fms/v1/demo/dev/CR1-000017/status";

fn status(payload: &[u8]) -> Delivery<'_> {
    Delivery {
        topic: STATUS,
        retained: true,
        ..delivery(payload, 200)
    }
}

// Each literal window is the complete, encoded q.e or q.t array.
pub(super) fn report(boot: u16, up: u8, e: &[u8], t: &[u8]) -> Vec<u8> {
    let mut bytes = b"\xaaab\x19".to_vec();
    bytes.extend(boot.to_be_bytes());
    bytes.extend(b"aq\xa2ae");
    bytes.extend(e);
    bytes.extend(b"at");
    bytes.extend(t);
    bytes.extend(b"bcn\x01bevbhbbmtfstatusbpv\x82\x01\x00bstfonlinebup");
    bytes.push(up);
    bytes.extend(b"calm\x80cdidjCR1-000017");
    bytes
}

async fn losses(pool: &PgPool) -> Vec<(String, serde_json::Value)> {
    sqlx::query!(
        r#"
        SELECT ring AS "ring!",
            sq AS "sq!"
        FROM ingestion.canrover_loss_events
        WHERE tenant_id = 'tenant-a'
            AND device_asset_id = 'device-a'
            AND org = 'demo'
            AND did = 'CR1-000017'
            AND event_key = 'data.lost'
            AND severity = 2
        ORDER BY evidence_id,
            ring
        "#
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| (row.ring, row.sq))
    .collect()
}

const EMPTY: &[u8] = b"\x82\x00\x00";

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn a_full_width_gap_waits_for_live_progress_across_restart_and_is_reported_once(
    pool: PgPool,
) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let high = b"\x82\x1a\xff\xff\xff\xff\x1a\xff\xff\xff\xff";
    for (up, t) in [(1, EMPTY), (2, &b"\x82\x07\x09"[..]), (3, high)] {
        assert_eq!(
            live.commit(status(&report(412, up, EMPTY, t)))
                .await
                .unwrap()
                .1,
            None
        );
    }
    assert_eq!(losses(&pool).await, []);
    drop(live);
    let mut restarted = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut restarted, &mapping, &policy).await;
    // The reconnect snapshot, duplicate delivery and stale status cannot
    // confirm, erase or move the pending gap.
    for (up, duplicate) in [(4, false), (5, true), (3, false)] {
        live.commit(Delivery {
            duplicate,
            ..status(&report(412, up, EMPTY, high))
        })
        .await
        .unwrap();
        assert_eq!(losses(&pool).await, []);
    }
    for up in [6, 6, 7] {
        live.commit(status(&report(412, up, EMPTY, high)))
            .await
            .unwrap();
        assert_eq!(
            losses(&pool).await,
            [("t".into(), serde_json::json!([[7, 4_294_967_294_u32]]))]
        );
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn interleaved_late_and_quarantined_records_count_but_ambiguous_damage_does_not(
    pool: PgPool,
) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let base = b"\x82\x19\x04i\x19\x04m";
    let moved = b"\x82\x19\x04l\x19\x04m";
    for (up, q) in [(1, EMPTY), (2, base), (3, moved)] {
        live.commit(status(&report(412, up, q, q))).await.unwrap();
    }
    assert_eq!(losses(&pool).await, []);
    // E1129 and T1129 have independent custody. E1131 is an alarm.
    // T1130 has a permanent failure. T1131 has the wrong channel.
    let diag = "fms/v1/demo/dev/CR1-000017/diag";
    let alarm = "fms/v1/demo/dev/CR1-000017/alm";
    let valid = b"\xa7ab\x19\x01\x9cam\x19\x04\x00bmtddiagbpv\x82\x01\x00bsq\x19\x04ibtq\xa1csrcdnonebup\x01";
    let bad = b"\xa7ab\x19\x01\x9cam\x19\x04\x00bmtddiagbpv\x82\x01\x00bsq\x19\x04jbtq\xa1csrcdnonebup\xf5";
    let ambiguous = b"\xa7ab\x19\x01\x9cam\x19\x04\x00bmtddiagbpv\x82\x01\x00bsq\x19\x04kbtq\xa1csrcdnonebup\x01";
    for (topic, bytes, outcome) in [
        (
            alarm,
            vector("E2-alarm", "publish_cbor_hex"),
            Some("accepted"),
        ),
        (diag, valid.to_vec(), Some("accepted")),
        (EVENT, ambiguous.to_vec(), None),
        (EVENT, boot("publish_cbor_hex"), Some("accepted")),
        (diag, bad.to_vec(), Some("quarantined")),
    ] {
        let (_, receipt) = live
            .commit(Delivery {
                topic,
                ..delivery(&bytes, 130)
            })
            .await
            .unwrap();
        assert_eq!(receipt.is_some(), outcome.is_some());
        if let Some(expected) = outcome {
            assert!(
                receipt
                    .unwrap()
                    .windows(expected.len())
                    .any(|s| s == expected.as_bytes())
            );
        }
    }
    // A normal reboot continues both sequences. Position 1132 is pending.
    live.commit(status(&report(413, 1, moved, moved)))
        .await
        .unwrap();
    assert_eq!(
        losses(&pool).await,
        [
            ("e".into(), serde_json::json!([[1130, 1130]])),
            ("t".into(), serde_json::json!([[1131, 1131]])),
        ]
    );
}

const DROP: &[u8] = b"\xaaab\x19\x01\x9cad\xa5bto\x09dfrom\x07drecs\x02dringatestuck\x01akmqueue.droppedam\x19\x03\xe8bmtcevtbpv\x82\x01\x00bsq\x19\x04ibtq\xa1csrcdnonecsev\x02csrccdev";

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn growing_drop_ranges_suppress_only_their_union_and_only_acceptance_closes_them(
    pool: PgPool,
) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let open = b"\x84\x0c\x0d\x03\x05";
    let grown = b"\x84\x0c\x0d\x03\x07";
    let clear = b"\x82\x0c\x0d";
    for (up, t) in [(1, EMPTY), (2, &b"\x82\x02\x0d"[..]), (3, open)] {
        live.commit(status(&report(412, up, EMPTY, t)))
            .await
            .unwrap();
    }
    let mut invalid = DROP.to_vec();
    let pos = invalid.windows(6).position(|k| k == b"estuck").unwrap();
    invalid[pos + 6] = 3;
    let receipt = live
        .commit(delivery(&invalid, 100))
        .await
        .unwrap()
        .1
        .unwrap();
    assert!(receipt.windows(11).any(|s| s == b"quarantined"));
    let ranges = async || {
        let row = sqlx::query!(
            r#"
            SELECT outstanding::text AS "outstanding!",
                confirmed::text AS "confirmed!"
            FROM ingestion.canrover_drop_ranges
            WHERE tenant_id = 'tenant-a'
                AND device_asset_id = 'device-a'
                AND ring = 't'
            "#
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        (row.outstanding, row.confirmed)
    };
    assert_eq!(ranges().await, ("{[3,6)}".into(), "{}".into()));
    // Same E key as the rejected report. Even valid details cannot
    // promote it. The device must reissue under a different sequence.
    let conflict = live.commit(delivery(DROP, 101)).await.unwrap().1.unwrap();
    assert!(conflict.windows(11).any(|s| s == b"quarantined"));
    assert_eq!(ranges().await, ("{[3,6)}".into(), "{}".into()));
    let sq = DROP.windows(4).position(|k| k == b"bsq\x19").unwrap();
    for suffix in *b"jjk" {
        let mut final_report = DROP.to_vec();
        final_report[sq + 5] = suffix;
        let receipt = live
            .commit(delivery(&final_report, 102))
            .await
            .unwrap()
            .1
            .unwrap();
        assert!(receipt.windows(8).any(|s| s == b"accepted"));
    }
    for (up, t) in [(4, &grown[..]), (5, clear)] {
        live.commit(status(&report(412, up, EMPTY, t)))
            .await
            .unwrap();
        assert_eq!(ranges().await, ("{[3,7)}".into(), "{[7,10)}".into()));
        assert_eq!(
            losses(&pool).await,
            [("t".into(), serde_json::json!([[2, 2], [10, 11]]))]
        );
    }
    // The span includes holes. Never infer a third drop, add a repeated
    // report, or identify a specific failed NOR write without evidence.
    let counts: Vec<_> = sqlx::query!(
        r#"
        SELECT records AS "records!",
            stuck AS "stuck!"
        FROM ingestion.canrover_drop_reports
        WHERE tenant_id = 'tenant-a'
            AND ring = 't'
        "#
    )
    .fetch_all(&pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| (row.records, row.stuck))
    .collect();
    assert_eq!(counts, [(2, 1)]);
}

const RESET: &[u8] = b"\xaaab\x19\x01\x9cad\xa2cwhyfbrokendringatakkqueue.resetam\x19\x03\xe8bmtcevtbpv\x82\x01\x00bsq\x19\x04ibtq\xa1csrcdnonecsev\x02csrccdev";

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn only_a_higher_boot_reset_restarts_the_named_ring_at_zero(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let old = b"\x84\x07\x09\x00\x02";
    for up in [1, 2] {
        live.commit(status(&report(411, up, old, old)))
            .await
            .unwrap();
    }
    let mut same_boot = RESET.to_vec();
    same_boot[5] = 0x9b;
    assert!(
        live.commit(delivery(&same_boot, 100))
            .await
            .unwrap()
            .1
            .is_some()
    );
    for up in [3, 4] {
        live.commit(status(&report(411, up, old, old)))
            .await
            .unwrap();
        assert_eq!(losses(&pool).await, []);
    }
    let reset = recovery::wrap(RESET, false);
    let receipt = live
        .commit(Delivery {
            topic: "fms/v1/demo/dev/CR1-000017/recover",
            ..delivery(&reset, 110)
        })
        .await
        .unwrap()
        .1
        .unwrap();
    assert!(receipt.windows(8).any(|s| s == b"accepted"));
    let e = b"\x82\x09\x09";
    let t = b"\x82\x03\x03";
    live.commit(status(&report(412, 1, e, t))).await.unwrap();
    assert_eq!(losses(&pool).await, []);
    // Old receipts and ranges must stay in the previous T epoch.
    let diag =
        b"\xa7ab\x19\x01\x9bam\x19\x04\x00bmtddiagbpv\x82\x01\x00bsq\x00btq\xa1csrcdnonebup\x01";
    let (_, old_receipt) = live
        .commit(Delivery {
            topic: "fms/v1/demo/dev/CR1-000017/diag",
            ..delivery(diag, 111)
        })
        .await
        .unwrap();
    assert!(old_receipt.unwrap().windows(8).any(|s| s == b"accepted"));
    for up in [2, 3] {
        assert_eq!(
            live.commit(delivery(RESET, 120)).await.unwrap().1.as_ref(),
            Some(&receipt)
        );
        live.commit(status(&report(412, up, e, t))).await.unwrap();
        assert_eq!(
            losses(&pool).await,
            [
                ("e".into(), serde_json::json!([[7, 8]])),
                ("t".into(), serde_json::json!([[0, 2]])),
            ]
        );
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn same_second_t_progress_and_fragmented_loss_resume_after_the_last_reported_gap(
    pool: PgPool,
) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let base = b"\x82\x19\x01\x00\x19\x01\x83";
    let moved = b"\x82\x19\x01\x83\x19\x01\x83";
    for up in [1, 2] {
        live.commit(status(&report(412, up, EMPTY, base)))
            .await
            .unwrap();
    }
    for low in (1..=129).step_by(2) {
        let mut bytes =
            b"\xa7ab\x19\x01\x9cam\x19\x04\x00bmtddiagbpv\x82\x01\x00bsq\x19\x01".to_vec();
        bytes.push(low);
        bytes.extend(b"btq\xa1csrcdnonebup\x01");
        let (_, receipt) = live
            .commit(Delivery {
                topic: "fms/v1/demo/dev/CR1-000017/diag",
                ..delivery(&bytes, 130)
            })
            .await
            .unwrap();
        assert!(receipt.unwrap().windows(8).any(|s| s == b"accepted"));
    }
    live.commit(status(&report(412, 2, EMPTY, moved)))
        .await
        .unwrap();
    assert_eq!(losses(&pool).await, []);
    let first: Vec<_> = (256..384).step_by(2).map(|n| [n, n]).collect();
    live.commit(status(&report(412, 3, EMPTY, moved)))
        .await
        .unwrap();
    let mut expected = vec![("t".into(), serde_json::json!(first))];
    assert_eq!(losses(&pool).await, expected);
    expected.push(("t".into(), serde_json::json!([[384, 384], [386, 386]])));
    for up in [4, 5] {
        live.commit(status(&report(412, up, EMPTY, moved)))
            .await
            .unwrap();
        assert_eq!(losses(&pool).await, expected);
    }
    let app = diagnostics::operator(&pool).await;
    let before = diagnostics::read(&app, "tenant-a").await;
    let checks = before["checks"]["items"].as_array().unwrap();
    let clocks: Vec<_> = expected
        .iter()
        .map(|(ring, lost)| {
            let check = checks.iter().find(|c| c["lost"] == *lost).unwrap();
            assert_eq!(check["ring"], ring.as_str());
            assert_eq!(check["received_at_ms"], 200);
            check["loss_event_ms"].as_i64().unwrap()
        })
        .collect();
    assert!(clocks[0] < clocks[1]);
    assert_eq!(before["outbox_head"]["loss_event_ms"], clocks[0]);
    assert_eq!(before["outbox_head"]["received_at_ms"], 200);
    let first = sqlx::query!(
        r"
        UPDATE
            ingestion.canrover_publications
        SET ordinal = 1
        WHERE tenant_id = 'tenant-a'
            AND device_asset_id = 'device-a'
            AND ring = 't'
            AND event_ms = $1
        ",
        clocks[0]
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(first.rows_affected(), 1);
    let advanced = diagnostics::read(&app, "tenant-a").await;
    assert_eq!(advanced["outbox_head"]["loss_event_ms"], clocks[1]);
    assert_eq!(advanced["outbox_head"]["received_at_ms"], 200);
    assert_eq!(advanced["checks"], before["checks"]);
    for up in 6..=10 {
        live.commit(status(&report(412, up, EMPTY, moved)))
            .await
            .unwrap();
    }
    let limited = diagnostics::read(&app, "tenant-a").await;
    assert_eq!(limited["outbox_head"]["loss_event_ms"], clocks[1]);
    assert_eq!(limited["checks"]["truncated"], true);
    assert!(
        limited["checks"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|check| check.get("loss_event_ms") == Some(&serde_json::Value::Null))
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn a_suppressed_second_ring_rolls_back_both_checks_and_the_status(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let moved = b"\x82\x01\x01";
    for (up, q) in [(1, EMPTY), (2, EMPTY), (3, moved)] {
        live.commit(status(&report(412, up, q, q))).await.unwrap();
    }
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.suppress_t ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            RETURN NULL;
        END
        $$;

        CREATE TRIGGER suppress_t
            BEFORE INSERT ON ingestion.canrover_sequence_checks
            FOR EACH ROW
            WHEN (NEW.ring = 't')
            EXECUTE FUNCTION ingestion.suppress_t ();
    " })
    .execute(&pool)
    .await
    .unwrap();
    let confirm = report(412, 4, moved, moved);
    assert_eq!(live.commit(status(&confirm)).await.unwrap_err(), Rejected);
    assert_eq!(losses(&pool).await, []);
    sqlx::query!("DROP TRIGGER suppress_t ON ingestion.canrover_sequence_checks")
        .execute(&pool)
        .await
        .unwrap();
    // A changed but still legal window must also veto the status.
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.change_t ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            NEW.oldest := 0;
            RETURN NEW;
        END
        $$;

        CREATE TRIGGER alter_t
            BEFORE INSERT ON ingestion.canrover_sequence_checks
            FOR EACH ROW
            WHEN (NEW.ring = 't')
            EXECUTE FUNCTION ingestion.change_t ();
    " })
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(live.commit(status(&confirm)).await.unwrap_err(), Rejected);
    assert_eq!(losses(&pool).await, []);
    sqlx::query!("DROP TRIGGER alter_t ON ingestion.canrover_sequence_checks")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(live.commit(status(&confirm)).await.unwrap().1, None);
    assert_eq!(
        losses(&pool).await,
        [
            ("e".into(), serde_json::json!([[0, 0]])),
            ("t".into(), serde_json::json!([[0, 0]])),
        ]
    );
    assert!(
        sqlx::query!("DELETE FROM ingestion.canrover_sequence_checks")
            .execute(&pool)
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn another_tenants_identical_device_cannot_fill_a_hole_or_move_a_cursor(pool: PgPool) {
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
    let base = b"\x82\x19\x04i\x19\x04j";
    let moved = b"\x82\x19\x04j\x19\x04j";
    for (up, e) in [(1, EMPTY), (2, base), (3, moved)] {
        first
            .commit(status(&report(412, up, e, EMPTY)))
            .await
            .unwrap();
    }
    for up in [1, 2, 3] {
        other
            .commit(status(&report(412, up, moved, EMPTY)))
            .await
            .unwrap();
    }
    assert_eq!(losses(&pool).await, []);
    other
        .commit(delivery(&boot("publish_cbor_hex"), 122))
        .await
        .unwrap();
    first
        .commit(status(&report(412, 4, moved, EMPTY)))
        .await
        .unwrap();
    assert_eq!(
        losses(&pool).await,
        [("e".into(), serde_json::json!([[1129, 1129]]))]
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn delayed_reset_rechecks_old_boot_evidence_without_repeating_new_boot_losses(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    // The old boot explains T0. The first loss in boot 412 covers T1–2.
    let old = b"\x84\x00\x01\x00\x00";
    let moved = b"\x82\x03\x03";
    for (boot, up, window) in [
        (411, 1, &old[..]),
        (411, 2, old),
        (412, 1, moved),
        (412, 2, moved),
    ] {
        live.commit(status(&report(boot, up, EMPTY, window)))
            .await
            .unwrap();
    }
    let mut expected = vec![("t".into(), serde_json::json!([[1, 2]]))];
    assert_eq!(losses(&pool).await, expected);
    let receipt = live.commit(delivery(RESET, 120)).await.unwrap().1.unwrap();
    assert!(receipt.windows(8).any(|s| s == b"accepted"));
    live.commit(status(&report(412, 3, EMPTY, moved)))
        .await
        .unwrap();
    assert_eq!(losses(&pool).await, expected);
    expected.push(("t".into(), serde_json::json!([[0, 0]])));
    for up in [4, 5] {
        live.commit(status(&report(412, up, EMPTY, moved)))
            .await
            .unwrap();
        assert_eq!(losses(&pool).await, expected);
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn a_drop_report_cannot_explain_its_own_or_later_event_positions(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    for up in [1, 2] {
        live.commit(status(&report(412, up, b"\x82\x19\x04i\x19\x04l", EMPTY)))
            .await
            .unwrap();
    }
    let impossible = b"\xaaab\x19\x01\x9cad\xa5bto\x19\x04kdfrom\x19\x04jdrecs\x02dringaeestuck\x01akmqueue.droppedam\x19\x03\xe8bmtcevtbpv\x82\x01\x00bsq\x19\x04ibtq\xa1csrcdnonecsev\x02csrccdev";
    let receipt = live
        .commit(delivery(impossible, 120))
        .await
        .unwrap()
        .1
        .unwrap();
    assert!(receipt.windows(11).any(|s| s == b"quarantined"));
    for up in [3, 4] {
        live.commit(status(&report(412, up, b"\x82\x19\x04l\x19\x04l", EMPTY)))
            .await
            .unwrap();
    }
    assert_eq!(
        losses(&pool).await,
        [("e".into(), serde_json::json!([[1130, 1131]]))]
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn confirming_status_waits_for_the_terminal_commit_and_sees_its_receipt(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut a = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut b = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut first = application_connection(&pool, &mut a, &mapping, &policy).await;
    let mut second = application_connection(&pool, &mut b, &mapping, &policy).await;
    let base = b"\x82\x19\x04i\x19\x04k";
    let moved = b"\x82\x19\x04k\x19\x04k";
    for (up, e) in [(1, base), (2, base), (3, moved)] {
        second
            .commit(status(&report(412, up, e, EMPTY)))
            .await
            .unwrap();
    }
    let mut controller = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE ingestion.canrover_application_work IN SHARE MODE")
        .execute(&mut *controller)
        .await
        .unwrap();
    let holder = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
        .fetch_one(&mut *controller)
        .await
        .unwrap();
    let frame = boot("publish_cbor_hex");
    let confirm = report(412, 4, moved, EMPTY);
    tokio::time::timeout(Duration::from_secs(20), async {
        let winner = first.commit(delivery(&frame, 100));
        let check = second.commit(status(&confirm));
        tokio::pin!(winner, check);
        let writer = tokio::select! {
            _result = &mut winner => panic!("premature receipt"),
            pid = blocked(&pool, holder, "relation") => pid,
        };
        tokio::select! {
            _result = &mut winner => panic!("premature receipt"),
            _result = &mut check => panic!("premature loss decision"),
            _pid = blocked(&pool, writer, "advisory") => {}
        }
        controller.commit().await.unwrap();
        let (one, two) = tokio::join!(winner, check);
        assert_eq!(one.unwrap().1.unwrap(), expected_ack());
        assert_eq!(two.unwrap().1, None);
    })
    .await
    .expect("status must wait for the first terminal writer");
    assert_eq!(
        losses(&pool).await,
        [("e".into(), serde_json::json!([[1130, 1130]]))]
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn database_rejects_impossible_queue_projections_before_settlement(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    // The boot assignment records status without running sequence checks.
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.stage_snapshot = None;
    live.subscribed(false).await.unwrap();
    for up in [1, 2] {
        live.commit(status(&report(412, up, EMPTY, EMPTY)))
            .await
            .unwrap();
    }
    let invalid = sqlx::query!(
        r"
        INSERT INTO ingestion.canrover_sequence_checks (
            tenant_id,
            evidence_id,
            ring,
            oldest,
            next_sequence)
        SELECT tenant_id,
            evidence_id,
            't',
            2,
            1
        FROM ingestion.canrover_snapshots
        WHERE tenant_id = 'tenant-a'
            AND advanced
        "
    )
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(
        invalid.as_database_error().unwrap().constraint(),
        Some("ck_canrover_sequence_window")
    );
    live.records = Records::Application;
    let receipt = live.commit(delivery(DROP, 100)).await.unwrap().1.unwrap();
    for invalid in [
        serde_json::json!({"drop_stuck": 3}),
        serde_json::json!({"report_ring": "e", "drop_to": 1129}),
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
            Some("ck_canrover_queue_event")
        );
    }
    assert_eq!(
        live.commit(delivery(DROP, 101)).await.unwrap().1.unwrap(),
        receipt
    );
    assert_eq!(losses(&pool).await, []);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn reset_before_tracking_excludes_older_receipts_but_preserves_the_initial_floor(
    pool: PgPool,
) {
    initial_reset(pool, ResetOrder::BeforeTracking).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn delayed_initial_reset_invalidates_older_coverage_only_from_the_initial_floor(
    pool: PgPool,
) {
    initial_reset(pool, ResetOrder::AfterSettlement).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResetOrder {
    BeforeTracking,
    AfterSettlement,
}

async fn initial_reset(pool: PgPool, order: ResetOrder) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    live.commit(status(&report(411, 1, EMPTY, EMPTY)))
        .await
        .unwrap();
    // Old T7 and the old final range cannot explain reused T7–9.
    let diag =
        b"\xa7ab\x19\x01\x9bam\x19\x04\x00bmtddiagbpv\x82\x01\x00bsq\x07btq\xa1csrcdnonebup\x01";
    let mut prior = DROP.to_vec();
    prior[5] = 0x9b;
    for (topic, bytes) in [
        ("fms/v1/demo/dev/CR1-000017/diag", &diag[..]),
        (EVENT, prior.as_slice()),
    ] {
        let receipt = live
            .commit(Delivery {
                topic,
                ..delivery(bytes, 110)
            })
            .await
            .unwrap()
            .1
            .unwrap();
        assert!(receipt.windows(8).any(|s| s == b"accepted"));
    }
    if order == ResetOrder::BeforeTracking {
        let receipt = live.commit(delivery(RESET, 110)).await.unwrap().1.unwrap();
        assert!(receipt.windows(8).any(|s| s == b"accepted"));
    }
    let initial = b"\x82\x07\x0a";
    let moved = b"\x82\x0a\x0a";
    for (up, t) in [(1, initial), (2, moved)] {
        live.commit(status(&report(412, up, EMPTY, t)))
            .await
            .unwrap();
        assert_eq!(losses(&pool).await, []);
    }
    live.commit(status(&report(412, 3, EMPTY, moved)))
        .await
        .unwrap();
    if order == ResetOrder::AfterSettlement {
        assert_eq!(losses(&pool).await, []);
        let receipt = live.commit(delivery(RESET, 120)).await.unwrap().1.unwrap();
        assert!(receipt.windows(8).any(|s| s == b"accepted"));
        live.commit(status(&report(412, 4, EMPTY, moved)))
            .await
            .unwrap();
        assert_eq!(losses(&pool).await, []);
        live.commit(status(&report(412, 5, EMPTY, moved)))
            .await
            .unwrap();
    }
    assert_eq!(
        losses(&pool).await,
        [("t".into(), serde_json::json!([[7, 9]]))]
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn delayed_reset_pages_prior_decisions_before_expanding_their_intervals(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let window = |n| [0x82, 0x18, n, 0x18, n];
    for up in [1, 2] {
        live.commit(status(&report(411, up, EMPTY, &window(24))))
            .await
            .unwrap();
    }
    for n in 25..=90 {
        live.commit(status(&report(412, 1, EMPTY, &window(n))))
            .await
            .unwrap();
    }
    live.commit(status(&report(412, 2, EMPTY, &window(90))))
        .await
        .unwrap();
    let mut expected: Vec<_> = (24..90)
        .map(|n| ("t".into(), serde_json::json!([[n, n]])))
        .collect();
    assert_eq!(losses(&pool).await, expected);
    let receipt = live.commit(delivery(RESET, 120)).await.unwrap().1.unwrap();
    assert!(receipt.windows(8).any(|s| s == b"accepted"));
    for up in [3, 4] {
        live.commit(status(&report(412, up, EMPTY, &window(92))))
            .await
            .unwrap();
    }
    // The first 64 prior decisions explain T24–87. Do not settle
    // through the next two decisions until they have been inspected.
    expected.push(("t".into(), serde_json::json!([[0, 23]])));
    assert_eq!(losses(&pool).await, expected);
    expected.push(("t".into(), serde_json::json!([[90, 91]])));
    for up in [5, 6] {
        live.commit(status(&report(412, up, EMPTY, &window(92))))
            .await
            .unwrap();
        assert_eq!(losses(&pool).await, expected);
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn canrover_diagnostics_distinguish_open_and_confirmed_drops_from_loss(pool: PgPool) {
    use serde_json::json;
    let (mapping, policy) = provision(&pool).await;
    let app = diagnostics::operator(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let open = b"\x84\x0c\x0d\x03\x05";
    let grown = b"\x84\x0c\x0d\x03\x07";
    for (up, t) in [(1, EMPTY), (2, &b"\x82\x02\x0d"[..]), (3, open)] {
        live.commit(status(&report(412, up, EMPTY, t)))
            .await
            .unwrap();
    }
    live.commit(delivery(DROP, 100)).await.unwrap();
    let before = diagnostics::read(&app, "tenant-a").await;
    assert_eq!(
        before["records"]["items"][0]["drop"],
        json!({
            "ring":"t","first":7,"last":9,"records":2,"stuck":1
        })
    );
    assert_eq!(before["checks"]["items"][1]["open_drop"], json!([3, 5]));
    assert_eq!(before["checks"]["items"][1]["lost"], json!([]));
    assert_eq!(
        before["checks"]["items"][1].get("loss_event_ms"),
        Some(&serde_json::Value::Null)
    );
    assert_eq!(before.get("outbox_head"), Some(&serde_json::Value::Null));
    live.commit(status(&report(412, 4, EMPTY, grown)))
        .await
        .unwrap();
    let after = diagnostics::read(&app, "tenant-a").await;
    let check = &after["checks"]["items"][1];
    assert_eq!(check["ring"], "t");
    assert_eq!(check["boot"], 412);
    assert_eq!(check["oldest"], 12);
    assert_eq!(check["checked_until"], 12);
    assert_eq!(check["lost"], json!([[2, 2], [10, 11]]));
    assert_eq!(check["open_drop"], json!([3, 7]));
    let head = &after["outbox_head"];
    assert_eq!(head["loss_ring"], "t");
    assert!(head["loss_event_ms"].is_i64());
    assert_eq!(head["loss_event_ms"], check["loss_event_ms"]);
    assert_eq!(head["received_at_ms"], 200);
    assert!(head["age_ms"].is_u64());
    assert_eq!(head["acknowledged"], 0);
    assert_eq!(head["total"], 1);
    assert_eq!(after["status"]["within_heartbeat_window"], false);
    for up in 5..=10 {
        live.commit(status(&report(412, up, EMPTY, grown)))
            .await
            .unwrap();
    }
    let limited = diagnostics::read(&app, "tenant-a").await;
    assert_eq!(limited["checks"]["truncated"], true);
    assert_eq!(limited["checks"]["items"].as_array().unwrap().len(), 8);
    assert_eq!(limited["outbox_head"]["loss_ring"], "t");
}

#[path = "../../../../tests/tcp_owner/fixture.rs"]
mod tcp;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn mqtt_first_binds_original_boundary_on_tcp_upgrade(pool: PgPool) {
    use fleetiq_ingestion::tcp_reset::{Decision, Declaration};
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let mut event = RESET.to_vec();
    event.splice(3..6, [0x18, 42]);
    let receipt = live.commit(delivery(&event, 100)).await.unwrap().1.unwrap();
    assert!(receipt.windows(8).any(|s| s == b"accepted"));
    tcp::admit(&pool).await;
    let owner = tcp::claim(&pool).await;
    let request = |name| Declaration::parse(&tcp::reset(name)[14..24]).unwrap();
    assert_eq!(
        owner.reset(request("overlap")).await.unwrap(),
        Decision::Superseded
    );
    assert_eq!(
        owner.reset(request("replace")).await.unwrap(),
        Decision::Confirmed
    );
    assert_eq!(
        owner.reset(request("changed_reason")).await.unwrap(),
        Decision::Conflict
    );
}
