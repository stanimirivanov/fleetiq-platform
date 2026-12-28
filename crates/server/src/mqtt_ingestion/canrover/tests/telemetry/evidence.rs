//! Distinguish publication, permanent content and time evidence across boots.
use super::*;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn utc_record_retried_after_clock_loss_still_earns_its_receipt(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &ModeFour,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let first = batch(1, 4);
    live.commit(input(&first, LIVE, 1, 50)).await.unwrap();
    let mut retry = backlog();
    let at = retry.windows(3).position(|k| k == b"btp").unwrap();
    retry.drain(at..at + 12);
    retry[0] -= 1;
    let (_, reply) = live.commit(input(&retry, HIST, 1, 70)).await.unwrap();
    assert_eq!(reply, Some(receipt()));
    quarantine::assert_no_damage(&pool).await;
    winner(&pool, &first, false, 1).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn misrouted_retained_batch_is_only_durable_damage(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &ModeFour,
    );
    live.records = telemetry();
    live.stage_snapshot = None;
    live.subscribed(false).await.unwrap();
    let first = batch(1, 4);
    for topic in [
        "fms/v1/demo/dev/CR1-000017/status",
        "fms/v1/demo/dev/CR1-000017/meta",
    ] {
        let (proof, reply) = live
            .commit(Delivery {
                retained: true,
                ..input(&first, topic, 1, 50)
            })
            .await
            .unwrap();
        assert_eq!(reply, None);
        assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
        live.authorize(&proof, Effect::Settle(topic)).await.unwrap();
        let evidence: Vec<u8> = sqlx::query_scalar(indoc::indoc! {r"
            SELECT q.payload
            FROM ingestion.canrover_quarantine q
                JOIN ingestion.canrover_operator_alerts a USING (tenant_id, delivery_id)
            WHERE q.tenant_id = 'tenant-a'
                AND q.topic = $1
                AND q.message_id IS NULL
                AND q.ring IS NULL
                AND a.status = 'pending'
            "})
        .bind(topic)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(evidence, first);
    }
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
    assert_eq!(outbox(&pool).await, [] as [serde_json::Value; 0]);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn missing_both_parts_and_position_is_permanent_under_the_original_key(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let empty = hex(concat!(
        "a7616201626d7463746c6d627076820100627371016274301b000001a2a77e4500",
        "6274701b000001a2a77e4514627471a263616765016373726364676e7373"
    ));
    for qos in [0, 1] {
        let (_, reply) = live.commit(input(&empty, LIVE, qos, 50)).await.unwrap();
        let quarantined = hex(concat!(
            "a3626d746361636b6270768201006461636b738185617401016b71756172616e74696e656450",
            "c6095a804532fbd023b71e5f10c006d1"
        ));
        assert_eq!(reply, (qos == 1).then_some(quarantined));
    }
    let reasons: Vec<String> = sqlx::query_scalar(indoc::indoc! {r"
        SELECT q.reason
        FROM ingestion.canrover_quarantine q
            JOIN ingestion.canrover_operator_alerts a USING (tenant_id, delivery_id)
            JOIN ingestion.canrover_outcomes o USING (tenant_id, message_id)
        WHERE q.tenant_id = 'tenant-a'
            AND q.payload = $1
            AND a.status = 'pending'
            AND o.outcome = 'quarantined'
        ORDER BY q.qos
        "})
    .bind(empty)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(reasons, ["invalid_application", "repeat"]);
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn previous_known_boot_ends_at_its_last_frame(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &ModeFour,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    live.commit(input(&batch(1, 4), LIVE, 1, 50)).await.unwrap();
    drop(live);
    let mut next = connection(&pool, &mut host, &mapping, &policy);
    next.records = telemetry();
    next.subscribed(true).await.unwrap();
    // Boot 2. First frame of a short known ID at monotonic 10 ms.
    let later = hex(concat!(
        "a7616202617081a361668184190302004001636275730063737263626131",
        "626d300a626d7463746c6d62707682010062737102627471a163737263646e6f6e65"
    ));
    assert!(
        next.commit(input(&later, LIVE, 1, 100))
            .await
            .unwrap()
            .1
            .is_some()
    );
    let messages = outbox(&pool).await;
    assert_eq!(messages[3]["tq"]["lo"], BASE + 3);
    assert_eq!(messages[3]["t0"], BASE + 13);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn database_rejects_missing_worker_and_null_revision_evidence(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &ModeFour,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let first = batch(1, 4);
    live.commit(input(&first, LIVE, 1, 50)).await.unwrap();
    // Deliberately replay an invalid row. The shape check must reject it
    // before either a duplicate key or a missing original can be considered.
    for field in [
        "worker",
        "resolution",
        "frames",
        "samples",
        "t0",
        "state",
        "replies",
        "dt",
    ] {
        let error = sqlx::query(indoc::indoc! {r"
            INSERT INTO ingestion.canrover_normalisations (
                tenant_id,
                message_id,
                catalogue,
                context,
                equipment,
                revision,
                message_count)
            SELECT tenant_id,
                message_id,
                catalogue,
                CASE WHEN $1::text IN ('state', 'replies') THEN
                    jsonb_set(context, ARRAY['worker', 'turn', $1], '[1]')
                ELSE
                    context - $1::text
                END,
                equipment,
                CASE WHEN $1 = 'dt' THEN
                    jsonb_set(revision, '{frames,0,dt}', '-1')
                ELSE
                    jsonb_set(revision, ARRAY[$1], 'null', FALSE)
                END,
                message_count
            FROM ingestion.canrover_normalisations
            WHERE tenant_id = 'tenant-a'
            "})
        .bind(field)
        .execute(&pool)
        .await
        .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().constraint(),
            Some("ck_canrover_normalisation")
        );
    }
    winner(&pool, &first, false, 1).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn malformed_raw_parts_are_distinct_from_uncommissioned_forms(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let raw = batch(1, 4);
    let at = raw.windows(3).position(|k| k == b"bmt").unwrap();
    for (sequence, parts) in [
        (1, "f6"),                                                 // null parts
        (2, "81a2636275730063737263626131"),                       // no f
        (3, "81a36166f6636275730063737263626131"),                 // null f
        (4, "81a361668184190302006001636275730063737263626131"),   // text frame data
        (5, "81a361668184190302004001636275730063737263626132"),   // different slot
        (6, "81a36166818519030200400108636275730063737263626131"), // reserved flag
        (
            7,
            "81a36166818419030200401a00010000636275730063737263626131",
        ), // count beyond u16
    ] {
        let mut wire = batch(sequence, 4);
        wire.splice(6..at, hex(parts));
        let result = live.commit(input(&wire, LIVE, 1, 50)).await;
        if sequence <= 4 {
            let (proof, reply) = result.unwrap();
            assert!(reply.unwrap().windows(11).any(|s| s == b"quarantined"));
            live.authorize(&proof, Effect::Receipt(ACK)).await.unwrap();
        } else {
            assert_eq!(result.unwrap_err(), Rejected);
        }
    }
    let alerts: Vec<i64> = sqlx::query_scalar(indoc::indoc! {r"
        SELECT ring_sequence
        FROM ingestion.canrover_quarantine
            JOIN ingestion.canrover_operator_alerts USING (tenant_id, delivery_id)
        WHERE reason = 'invalid_application'
            AND status = 'pending'
        ORDER BY ring_sequence
        "})
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(alerts, [1, 2, 3, 4]);
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
}
