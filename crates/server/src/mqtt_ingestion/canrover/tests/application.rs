//! Independent synthetic source list. The consumer has no broker or live host.
use super::super::consumer::complete;
use super::*;

const DIAG: &str = "fms/v1/demo/dev/CR1-000017/diag";
const RECOVER: &str = "fms/v1/demo/dev/CR1-000017/recover";
const FUTURE: &[u8] = b"\xa9ab\x19\x01\x9cakmsensor.futuream\x19\x03\xe8bmtcevtbpv\x82\x01\x01bsq\x19\x04\x6abtq\xa1csrcdnonecsev\x02csrcba3";
pub(super) const COUNTERS: &[u8] = b"\xa8ab\x19\x01\x9cam\x19\x04\x00aq\xa2ddrop\x03dquar\x09bmtddiagbpv\x82\x01\x00bsq\x19\x04\x69btq\xa1csrcdnonebup\x01";

fn pinned_diagnostic() -> Vec<u8> {
    let v: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../../contracts/mqtt/canrover/v1/canrover-receipt-v1-vectors.json"
    ))
    .unwrap();
    let record = v["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "T5-diagnostics")
        .unwrap();
    hex(record["publish_cbor_hex"].as_str().unwrap())
}

async fn publish_offline(pool: &PgPool) {
    let (mapping, policy) = provision(pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(pool, &mut host, &mapping, &policy);
    live.records = Records::Application;
    live.subscribed(false).await.unwrap();
    let recovered = hex(concat!(
        "a7616219019c626d74677265636f76657262707682010062737119046963726177583f",
        "a8616219019c616d1904006171a26464726f7003647175617209626d746464696167",
        "627076820100627371190469627471a163737263646e6f6e6562757001",
        "6472696e6761746664696765737450c4de10b83ed34714b6d6f2338b56ff31",
    ));
    let counters = "7419019c19046968616363657074656450c4de10b83ed34714b6d6f2338b56ff31";
    let boot_ack = "6519019c190469686163636570746564505becc32e691fe8edfcb53cc772ad56d8";
    for (topic, bytes, millis, ack) in [
        (EVENT, boot("publish_cbor_hex"), 100, boot_ack),
        (RECOVER, recovered, 110, counters),
        (EVENT, journal_replay(), 120, boot_ack),
        (DIAG, COUNTERS.to_vec(), 130, counters),
        (
            EVENT,
            FUTURE.to_vec(),
            140,
            "6519019c19046a686163636570746564505a6c7a73211482fb73510c2322f31fb2",
        ),
        (
            DIAG,
            pinned_diagnostic(),
            150,
            "7419019c194328686163636570746564503b61eae7af066efa9a12ecc51be34c43",
        ),
    ] {
        let (proof, receipt) = live
            .commit(Delivery {
                topic,
                ..delivery(&bytes, millis)
            })
            .await
            .unwrap();
        assert_eq!(
            receipt.unwrap(),
            hex(&format!(
                "a3626d746361636b6270768201006461636b73818561{ack}"
            ))
        );
        live.authorize(&proof, Effect::Receipt(ACK)).await.unwrap();
        live.authorize(&proof, Effect::Settle(topic)).await.unwrap();
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn receipts_do_not_wait_for_application_availability(pool: PgPool) {
    publish_offline(&pool).await;
    assert_eq!(counts(&pool).await, (4, 4, 4, 0));
}

fn consumer(pool: &PgPool, tenant: &str) -> CanroverConsumer {
    CanroverConsumer {
        pool: pool.clone(),
        tenant: TenantId::new(tenant).unwrap(),
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn restart_catches_up_each_source_once_with_its_original_time(pool: PgPool) {
    publish_offline(&pool).await;
    let app = CanroverConsumer::open(
        (*pool.connect_options()).clone(),
        TenantId::new("tenant-a").unwrap(),
    )
    .await
    .unwrap();
    for _ in 0..4 {
        assert!(app.consume_one().await.unwrap());
    }
    assert!(!consumer(&pool, "tenant-a").consume_one().await.unwrap());
    let rows = sqlx::query!(
        r#"
        SELECT i.ring AS "ring!",
            i.boot AS "boot!",
            i.ring_sequence AS "ring_sequence!",
            i.received_at_ms AS "received_at_ms!",
            i.topic AS "topic!",
            r.clock_source,
            r.source_ms,
            r.clock_age_seconds,
            r.event_key,
            r.source_slot,
            r.severity,
            r.uptime_seconds,
            r.dropped,
            r.quarantined
        FROM ingestion.canrover_application_results r
            JOIN ingestion.canrover_application_inputs i USING (tenant_id, message_id)
            JOIN ingestion.canrover_application_progress p USING (tenant_id, message_id, generation)
        WHERE r.tenant_id = 'tenant-a'
            AND i.device_asset_id = 'device-a'
            AND i.org = 'demo'
            AND i.did = 'CR1-000017'
            AND p.available_at IS NULL
        ORDER BY i.received_at_ms
        "#
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 4);
    for (row, (ring, sq, at, topic, clock, ms)) in rows.iter().zip([
        ("e", 1129, 100, EVENT, "none", 850),
        ("t", 1129, 110, RECOVER, "none", 1024),
        ("e", 1130, 140, EVENT, "none", 1000),
        ("t", 17192, 150, DIAG, "gnss", 1_798_107_300_000),
    ]) {
        assert_eq!(row.boot, 412);
        assert_eq!(row.ring, ring);
        assert_eq!(row.ring_sequence, sq);
        assert_eq!(row.received_at_ms, at);
        assert_eq!(row.topic, topic);
        assert_eq!(row.clock_source, clock);
        assert_eq!(row.source_ms, ms);
    }
    assert_eq!(rows[0].event_key.as_deref(), Some("device.boot"));
    assert_eq!(rows[1].quarantined.as_ref().unwrap().to_string(), "9");
    assert_eq!(rows[1].dropped.as_ref().unwrap().to_string(), "3");
    assert_eq!(rows[2].event_key.as_deref(), Some("sensor.future"));
    assert_eq!(rows[2].source_slot.as_deref(), Some("a3"));
    assert_eq!(rows[2].severity, Some(2));
    assert_eq!(rows[3].clock_age_seconds, Some(1));
    assert_eq!(rows[3].uptime_seconds, Some(1632));
    assert!(rows[3].quarantined.is_none());
    assert_eq!(rows[3].dropped.as_ref().unwrap().to_string(), "0");
}

async fn result_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM ingestion.canrover_application_results"#
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn interrupt_after_effect_rolls_back_both_writes(pool: PgPool) {
    publish_offline(&pool).await;
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.interrupt_progress ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            PERFORM 1
            FROM ingestion.canrover_application_results
            WHERE tenant_id = NEW.tenant_id
                AND message_id = NEW.message_id
                AND generation = NEW.generation;
            IF NOT FOUND THEN
                RAISE EXCEPTION 'missing business effect';
            END IF;
            RETURN NULL;
        END;
        $$;

        CREATE TRIGGER interrupt_progress
            BEFORE UPDATE ON ingestion.canrover_application_progress
            FOR EACH ROW
            WHEN (NEW.available_at IS NULL)
            EXECUTE FUNCTION ingestion.interrupt_progress ();
        " })
    .execute(&pool)
    .await
    .unwrap();
    let claim = claim(&pool).await;
    assert_eq!(complete(&claim).await.unwrap_err(), Rejected);
    assert_eq!(result_count(&pool).await, 0);
    sqlx::query("DROP TRIGGER interrupt_progress ON ingestion.canrover_application_progress")
        .execute(&pool)
        .await
        .unwrap();
    complete(&claim).await.unwrap();
    assert_eq!(result_count(&pool).await, 1);
    assert_eq!(complete(&claim).await.unwrap_err(), Rejected);
    assert_eq!(result_count(&pool).await, 1);
}

async fn claim(pool: &PgPool) -> fleetiq_postgres::CanroverClaim {
    fleetiq_postgres::CanroverClaim::next(pool, &TenantId::new("tenant-a").unwrap())
        .await
        .unwrap()
        .unwrap()
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn abandoned_lease_is_reclaimed_and_fences_the_old_worker(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let frame = boot("publish_cbor_hex");
    let (_, receipt) = live.commit(delivery(&frame, 100)).await.unwrap();
    assert_eq!(receipt.unwrap(), expected_ack());
    // Simulate a process resuming after its database deadline without sleeping.
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.expire_first_claim ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            NEW.available_at := statement_timestamp() - INTERVAL '1 second';
            RETURN NEW;
        END;
        $$;

        CREATE TRIGGER expire_first_claim
            BEFORE UPDATE ON ingestion.canrover_application_progress
            FOR EACH ROW
            WHEN (NEW.generation = 1)
            EXECUTE FUNCTION ingestion.expire_first_claim ();
        " })
    .execute(&pool)
    .await
    .unwrap();
    let app = diagnostics::operator(&pool).await;
    let first = claim(&pool).await;
    let expired = diagnostics::read(&app, "tenant-a").await;
    assert_eq!(expired["records"]["items"][0]["application"], "expired");
    let next = claim(&pool).await;
    let reclaimed = diagnostics::read(&app, "tenant-a").await;
    assert_eq!(reclaimed["records"]["items"][0]["application"], "leased");
    assert!(!consumer(&pool, "tenant-a").consume_one().await.unwrap());
    assert_eq!(complete(&first).await.unwrap_err(), Rejected);
    assert_eq!(result_count(&pool).await, 0);
    complete(&next).await.unwrap();
    let (_, receipt) = live.commit(delivery(&journal_replay(), 300)).await.unwrap();
    assert_eq!(receipt.unwrap(), expected_ack());
    assert!(!consumer(&pool, "tenant-a").consume_one().await.unwrap());
    assert_eq!(result_count(&pool).await, 1);
    assert_winner(&pool, &frame).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn only_an_active_owning_tenant_can_claim_or_finish(pool: PgPool) {
    publish_offline(&pool).await;
    assert!(!consumer(&pool, "tenant-b").consume_one().await.unwrap());
    let work = claim(&pool).await;
    sqlx::query!("UPDATE metadata.tenants SET is_active = FALSE WHERE tenant_id = 'tenant-a'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(complete(&work).await.unwrap_err(), Rejected);
    assert_eq!(
        consumer(&pool, "tenant-a").consume_one().await.unwrap_err(),
        Rejected
    );
    assert_eq!(result_count(&pool).await, 0);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn diagnostic_custody_requires_a_successful_turn_and_the_correct_topic(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &quarantine::GuestRejection(1),
    );
    live.records = Records::Application;
    live.subscribed(false).await.unwrap();
    let diag = Delivery {
        topic: DIAG,
        ..delivery(COUNTERS, 100)
    };
    assert_eq!(live.commit(diag).await.unwrap_err(), Rejected);
    drop(live);
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.records = Records::Application;
    live.subscribed(true).await.unwrap();
    let (proof, receipt) = live.commit(delivery(COUNTERS, 150)).await.unwrap();
    assert!(receipt.is_none());
    assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
    let mut bad = COUNTERS.to_vec();
    *bad.last_mut().unwrap() = 0xf6;
    let (_, receipt) = live
        .commit(Delivery {
            topic: DIAG,
            ..delivery(&bad, 200)
        })
        .await
        .unwrap();
    let receipt = receipt.unwrap();
    assert!(receipt.windows(11).any(|s| s == b"quarantined"));
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
    assert!(!consumer(&pool, "tenant-a").consume_one().await.unwrap());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn missing_slot_keys_and_normaliser_events_cannot_claim_a_device_identity(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    for scope in [Records::Boot, Records::Application] {
        live.records = scope;
        for raw in [
            &b"\xa8ab\x19\x01\x9cam\x19\x03\xe8bmtcevtbpv\x82\x01\x00bsq\x19\x04ibtq\xa1csrcdnonecsev\x02csrcba3"[..],
            &b"\xa9ab\x19\x01\x9cak\x03am\x19\x03\xe8bmtcevtbpv\x82\x01\x00bsq\x19\x04ibtq\xa1csrcdnonecsev\x02csrcba3"[..],
            &b"\xa9ab\x19\x01\x9cakkdata.futuream\x19\x03\xe8bmtcevtbpv\x82\x01\x00bsq\x19\x04ibtq\xa1csrcdnonecsev\x02csrccdev"[..],
        ] {
            for (topic, bytes) in [(EVENT, raw), (RECOVER, &recovery::wrap(raw, false))] {
                let (proof, receipt) = live.commit(Delivery {topic,..delivery(bytes, 100)}).await.unwrap();
                assert!(receipt.is_none());
                assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
            }
        }
    }
    let (_, receipt) = live
        .commit(delivery(&boot("publish_cbor_hex"), 150))
        .await
        .unwrap();
    assert_eq!(receipt.unwrap(), expected_ack());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn invalid_loss_report_cannot_close_a_drop_range(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.records = Records::Application;
    live.subscribed(false).await.unwrap();
    let raw = b"\xaaab\x19\x01\x9cad\xa5bto\x09dfrom\x07drecs\x02dringaxestuck\x01akmqueue.droppedam\x19\x03\xe8bmtcevtbpv\x82\x01\x00bsq\x19\x04ibtq\xa1csrcdnonecsev\x02csrccdev";
    let expected = quarantine::quarantine_ack("43c3c9e9040abce182154db8db8c187c");
    for (topic, bytes) in [(RECOVER, recovery::wrap(raw, false)), (EVENT, raw.to_vec())] {
        let (_, receipt) = live
            .commit(Delivery {
                topic,
                ..delivery(&bytes, 100)
            })
            .await
            .unwrap();
        assert_eq!(receipt.unwrap(), expected);
    }
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn concurrent_consumers_skip_locked_work_then_catch_up(pool: PgPool) {
    publish_offline(&pool).await;
    let mut other = pool.begin().await.unwrap();
    let locked = sqlx::query_scalar!(
        r"
        SELECT message_id
        FROM ingestion.canrover_application_progress
        WHERE tenant_id = 'tenant-a'
        ORDER BY available_at,
            message_id
        FOR UPDATE
        LIMIT 3
        "
    )
    .fetch_all(&mut *other)
    .await
    .unwrap();
    assert_eq!(locked.len(), 3);
    let worker = CanroverConsumer::open(
        (*pool.connect_options()).clone(),
        TenantId::new("tenant-a").unwrap(),
    )
    .await
    .unwrap();
    assert!(worker.consume_one().await.unwrap());
    assert!(!worker.consume_one().await.unwrap());
    assert_eq!(result_count(&pool).await, 1);
    other.rollback().await.unwrap();
    for _ in locked {
        assert!(worker.consume_one().await.unwrap());
    }
    assert_eq!(result_count(&pool).await, 4);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn deadline_crossed_after_the_insert_rolls_back_the_business_effect(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let (_, receipt) = live
        .commit(delivery(&boot("publish_cbor_hex"), 100))
        .await
        .unwrap();
    assert_eq!(receipt.unwrap(), expected_ack());
    // This test owns its database. Freeze its clock at enqueue, then
    // advance to the exact first deadline only after inserting the effect.
    // The sequence survives rollback and proves the insert actually ran.
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE SEQUENCE ingestion.effect_witness;

        CREATE TABLE ingestion.test_clock AS
        SELECT available_at AS epoch
        FROM ingestion.canrover_application_progress;

        CREATE OR REPLACE FUNCTION ingestion.canrover_lease_time ()
            RETURNS timestamptz
            LANGUAGE sql
            VOLATILE
            AS $$
            SELECT epoch + CASE WHEN is_called THEN
                    INTERVAL '30 seconds'
                ELSE
                    INTERVAL '0 seconds'
                END
            FROM ingestion.test_clock
            CROSS JOIN ingestion.effect_witness;
        $$;

        CREATE FUNCTION ingestion.advance_clock ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            PERFORM nextval('ingestion.effect_witness');
            RETURN NEW;
        END;
        $$;

        CREATE TRIGGER advance_clock
            AFTER INSERT ON ingestion.canrover_application_results
            FOR EACH ROW
            WHEN (NEW.generation = 1)
            EXECUTE FUNCTION ingestion.advance_clock ();
    " })
    .execute(&pool)
    .await
    .unwrap();
    let app = consumer(&pool, "tenant-a");
    assert_eq!(app.consume_one().await.unwrap_err(), Rejected);
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT is_called FROM ingestion.effect_witness")
            .fetch_one(&pool)
            .await
            .unwrap()
    );
    assert_eq!(result_count(&pool).await, 0);
    assert!(app.consume_one().await.unwrap());
    assert!(!app.consume_one().await.unwrap());
    assert_eq!(result_count(&pool).await, 1);
}
