//! One known battery mode and an independent unknown CAN identifier.
use super::*;

const LIVE: &str = "fms/v1/demo/dev/CR1-000017/tlm/live";
const BASE: u64 = 1_798_106_400_000;

fn batch(sequence: u8, mode: u8) -> Vec<u8> {
    let mut raw = b"\xa8ab\x01ap\x81\xa3af\x82\x84\x19\x04\x04\x00\x41".to_vec();
    raw.extend([mode, 1]);
    raw.extend(b"\x84\x19\x05\x01\x03\x40\x01cbus\x00csrcba1bmtctlmbpv\x82\x01\x00bsq");
    raw.push(sequence);
    raw.extend(b"bt0\x1b");
    raw.extend(BASE.to_be_bytes());
    raw.extend(b"btp\x1b");
    raw.extend((BASE + 20).to_be_bytes());
    raw.extend(b"btq\xa2cage\x01csrcdgnss");
    raw
}

struct ModeFour;
impl BootTurn for ModeFour {
    async fn execute(
        &self,
        release: &ProtocolPackageRelease,
        payload: &[u8],
    ) -> Result<(LiveRequest, LiveDisposition), Failure> {
        let (request, mut disposition) = EmptyTurn.execute(release, payload).await?;
        if let LiveDisposition::Processed(response) = &mut disposition {
            response.turn.as_mut().unwrap().outputs.push(
                serde_json::from_value(serde_json::json!({
                    "endpoint": "a1", "signal": "battery.mode", "value": {"Integer": 4},
                    "unit": "1", "time": BASE, "quality": "good"
                }))
                .unwrap(),
            );
        }
        Ok((request, disposition))
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn complete_revision_and_ordered_effects_precede_confirmation(pool: PgPool) {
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
    let raw = batch(1, 4);
    let (proof, receipt) = live
        .commit(Delivery {
            topic: LIVE,
            ..delivery(&raw, BASE + 50)
        })
        .await
        .unwrap();
    assert!(receipt.is_some());
    assert_eq!(counts(&pool).await, (1, 1, 0, 0));
    let topics: Vec<String> =
        sqlx::query_scalar("SELECT kind FROM ingestion.canrover_outbox ORDER BY ordinal")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(topics, ["tlm", "alm", "evt"]);
    live.authorize(&proof, Effect::Receipt(ACK)).await.unwrap();
    live.authorize(&proof, Effect::Settle(LIVE)).await.unwrap();
}

fn telemetry() -> Records<'static> {
    Records::Telemetry {
        provisioned: UnixTimeMillis::new(1_798_100_000_000),
        template: None,
    }
}

const HIST: &str = "fms/v1/demo/dev/CR1-000017/tlm/hist";

fn receipt() -> Vec<u8> {
    hex(
        "a3626d746361636b6270768201006461636b7381856174010168616363657074656450838f5c32bec6877e8569b1ff36a45217",
    )
}

fn backlog() -> Vec<u8> {
    let mut raw = batch(1, 4);
    let at = raw.windows(3).position(|k| k == b"btp").unwrap();
    raw[at + 11] += 1;
    raw.splice(4..4, *b"ah\xf5");
    raw[0] += 1;
    raw
}

fn input<'a>(bytes: &'a [u8], topic: &'static str, qos: u8, at: u64) -> Delivery<'a> {
    Delivery {
        topic,
        qos,
        ..delivery(bytes, BASE + at)
    }
}

async fn winner(pool: &PgPool, first: &[u8], history: bool, qos: i16) {
    assert_eq!(counts(pool).await, (1, 1, 0, 0));
    let row = sqlx::query!(
        r#"
        SELECT m.payload,
            m.received_at_ms,
            e.topic,
            e.history,
            e.qos,
            e.published_at_ms,
            e.execution_sha256,
            e.stable_bytes,
            n.revision::text AS "revision!",
            n.equipment::text AS "equipment!",
            n.message_count,
            n.context -> 'worker' -> 'turn' ->> 'consumed' AS "consumed!"
        FROM ingestion.canrover_events e
            JOIN ingestion.accepted_messages m USING (tenant_id, message_id)
            JOIN ingestion.canrover_normalisations n USING (tenant_id, message_id)
        WHERE e.tenant_id = 'tenant-a'
            AND e.device_asset_id = 'device-a'
            AND e.ring = 't'
            AND e.boot = 1
            AND e.ring_sequence = 1
        "#
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(row.payload, first);
    assert_eq!(row.received_at_ms, 1_798_106_400_050);
    assert_eq!(
        row.published_at_ms,
        Some(if history {
            1_798_106_400_021
        } else {
            1_798_106_400_020
        })
    );
    assert_eq!(row.topic, if history { HIST } else { LIVE });
    assert_eq!((row.history, row.qos), (history, qos));
    assert_eq!(row.execution_sha256, replay_fingerprint());
    assert_eq!(row.consumed, first.len().to_string());
    assert_eq!(
        row.stable_bytes,
        hex(concat!(
            "a7616201617081a3616682841904040041040184190501034001636275730063737263626131",
            "626d7463746c6d627076820100627371016274301b000001a2a77e4500627471a263616765016373726364676e7373"
        ))
    );
    let revision: serde_json::Value = serde_json::from_str(&row.revision).unwrap();
    assert_eq!(revision["history"], history);
    assert_eq!(revision["rev"], 1);
    assert_eq!(revision["cat"], "778f39368af46d84");
    assert_eq!(revision["t0"], BASE);
    assert_eq!(revision["frames"][1]["t"], BASE + 3);
    assert_eq!(
        revision["samples"],
        serde_json::json!([{
            "frame": 0, "i": 10, "key": "battery.mode", "unit": "1", "dt": 0, "raw": 4, "v": 4, "q": 0
        }])
    );
    let messages = outbox(pool).await;
    assert_eq!(messages.len(), if history { 2 } else { 3 });
    assert_eq!(usize::try_from(row.message_count).unwrap(), messages.len());
    assert_eq!(messages[0], revision);
    let state: serde_json::Value = serde_json::from_str(&row.equipment).unwrap();
    if history {
        assert_eq!(state, serde_json::json!([]));
    } else {
        assert_eq!(state, serde_json::json!([messages[1]]));
        assert_eq!(messages[1]["k"], "battery.fault");
        assert_eq!(messages[1]["st"], "active");
        assert_eq!(messages[1]["aid"], 1);
    }
    let unknown = messages.last().unwrap();
    assert_eq!(unknown["k"], "data.unknown_id");
    assert_eq!(unknown["t"], BASE + 50);
    assert_eq!(
        unknown["d"]["ids"],
        serde_json::json!([{"id": 1281, "extended": false}])
    );
}

async fn outbox(pool: &PgPool) -> Vec<serde_json::Value> {
    sqlx::query_scalar!(
        r#"
        SELECT o.body::text AS "body!"
        FROM ingestion.canrover_outbox o
            JOIN ingestion.canrover_normalisations n USING (tenant_id, message_id)
        WHERE o.tenant_id = 'tenant-a'
        ORDER BY n.turn_id,
            o.ordinal
        "#
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .iter()
    .map(|s| serde_json::from_str(s).unwrap())
    .collect()
}

async fn retry_after_restart(pool: PgPool, history_first: bool) {
    let (mapping, policy) = provision(&pool).await;
    let live_bytes = batch(1, 4);
    let history_bytes = backlog();
    let mut order = [(&live_bytes, LIVE, 0), (&history_bytes, HIST, 1)];
    if history_first {
        order.reverse();
    }
    for (i, (bytes, topic, qos)) in order
        .into_iter()
        .chain([(&history_bytes, HIST, 1), (&live_bytes, LIVE, 1)])
        .enumerate()
    {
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
        live.subscribed(i > 0).await.unwrap();
        let (proof, ack) = live
            .commit(input(bytes, topic, qos, if i == 0 { 50 } else { 100 }))
            .await
            .unwrap();
        if qos == 0 {
            assert!(ack.is_none());
            assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
            assert!(live.authorize(&proof, Effect::Settle(LIVE)).await.is_err());
        } else {
            assert_eq!(ack.unwrap(), receipt());
            live.authorize(&proof, Effect::Receipt(ACK)).await.unwrap();
            live.authorize(&proof, Effect::Settle(topic)).await.unwrap();
        }
        winner(&pool, order[0].0, history_first, i16::from(order[0].2)).await;
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn live_copy_wins_without_receipt_before_history_and_live_retries(pool: PgPool) {
    retry_after_restart(pool, false).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn history_wins_before_live_copy_and_repeated_lost_responses(pool: PgPool) {
    retry_after_restart(pool, true).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn changed_unknown_frame_preserves_the_accepted_winner_and_alerts(pool: PgPool) {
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
    let mut changed = first.clone();
    changed[22] = 2;
    for qos in [0, 1] {
        let (_, reply) = live.commit(input(&changed, LIVE, qos, 100)).await.unwrap();
        assert_eq!(
            reply,
            (qos == 1).then(|| hex(concat!(
                "a3626d746361636b6270768201006461636b738185617401016b71756172616e74696e656450",
                "582b8ff5b96f4ab911c418cd08fcc704"
            )))
        );
    }
    let rows = sqlx::query!(
        r"
        SELECT q.qos,
            q.payload,
            q.reason
        FROM ingestion.canrover_quarantine q
            JOIN ingestion.canrover_operator_alerts a USING (tenant_id, delivery_id)
        WHERE a.status = 'pending'
        ORDER BY q.qos
        "
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    for (qos, row) in [0, 1].into_iter().zip(rows) {
        assert_eq!(qos, row.qos);
        assert_eq!(row.payload, changed);
        assert_eq!(row.reason, "conflict");
    }
    assert_eq!(
        live.commit(input(&backlog(), HIST, 1, 110))
            .await
            .unwrap()
            .1
            .unwrap(),
        receipt()
    );
    winner(&pool, &first, false, 1).await;
}

mod atomic;
mod evidence;
mod inspect;
mod isolated;
mod projection;
mod publication;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn canrover_diagnostics_do_not_credit_a_live_copy_for_a_later_receipt(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let app = diagnostics::operator(&pool).await;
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
    let permit = live
        .host
        .adapter_permit(live.session.as_ref().unwrap())
        .unwrap();
    live.adapter = Some(
        PostgresIngestionDiagnostics::new(pool.clone())
            .begin_canrover_connection(permit)
            .await
            .unwrap(),
    );
    live.refresh().await;
    let (_, ack) = live.commit(input(&batch(1, 4), LIVE, 0, 50)).await.unwrap();
    assert!(ack.is_none());
    let before = diagnostics::read(&app, "tenant-a").await;
    let acceptance = &before["records"]["items"][0];
    assert_eq!(acceptance["qos"], 0);
    assert_eq!(acceptance["received_at_ms"], BASE + 50);
    assert_eq!(
        acceptance.get("application"),
        Some(&serde_json::Value::Null)
    );
    assert_eq!(before["receipts"]["items"], serde_json::json!([]));
    let (proof, ack) = live.commit(input(&backlog(), HIST, 1, 90)).await.unwrap();
    assert_eq!(ack.unwrap(), receipt());
    live.authorize(&proof, Effect::Receipt(ACK)).await.unwrap();
    live.authorize(&proof, Effect::Settle(HIST)).await.unwrap();
    live.receipt_observed(&proof, Duration::from_millis(37))
        .await;
    let after = diagnostics::read(&app, "tenant-a").await;
    assert_eq!(after["records"], before["records"]);
    assert_eq!(
        after["receipts"]["items"],
        serde_json::json!([{
            "record":{"ring":"t","boot":1,"sequence":1},
            "outcome":"accepted","recovery":false,"received_at_ms":BASE + 90,"latency_ms":37
        }])
    );
}
