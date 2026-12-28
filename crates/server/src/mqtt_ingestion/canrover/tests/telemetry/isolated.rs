//! Candidate release workers, a componentized combined guest and real SQL.
use super::*;
use std::{path::PathBuf, process::Stdio};
use tokio::{io::AsyncWriteExt, process::Command};

async fn admit(pool: &PgPool) -> (Mapping, BrokerPolicy, PathBuf) {
    let workers = PathBuf::from(std::env::var_os("FLEETIQ_COMPAT_WORKERS").unwrap());
    let artifact = std::fs::read(std::env::var_os("FLEETIQ_BATTERY_COMPONENT").unwrap()).unwrap();
    let mut admission = Command::new(workers.join("fleetiq-protocol-admission"))
        .env_clear()
        .arg("identity-v1")
        .stdin(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        admission
            .stdin
            .take()
            .unwrap()
            .write_all(&artifact)
            .await
            .unwrap();
        assert_eq!(admission.wait().await.unwrap().code(), Some(0));
    })
    .await
    .unwrap();
    let (mapping, policy) = provision_artifact(pool, "canrover.fms", artifact).await;
    (mapping, policy, workers)
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
#[ignore = "requires candidate release workers and combined synthetic component"]
async fn admitted_worker_restores_alarms(pool: PgPool) {
    let (mapping, policy, workers) = admit(&pool).await;
    let first = batch(1, 4);
    {
        let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
        let worker = IsolatedLive::new(pool.clone(), workers.join("fleetiq-protocol-live"));
        let mut live = with_worker(
            &pool,
            &mut host,
            &mapping,
            &policy,
            reject_snapshot,
            &worker,
        );
        live.records = telemetry();
        live.subscribed(false).await.unwrap();
        let (proof, reply) = live.commit(input(&first, LIVE, 0, 50)).await.unwrap();
        assert!(reply.is_none());
        assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
        winner(&pool, &first, false, 0).await;
    }

    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let worker = IsolatedLive::new(pool.clone(), workers.join("fleetiq-protocol-live"));
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &worker,
    );
    live.records = telemetry();
    live.subscribed(true).await.unwrap();
    for _ in 0..2 {
        let (proof, reply) = live.commit(input(&backlog(), HIST, 1, 100)).await.unwrap();
        assert_eq!(reply.unwrap(), receipt());
        live.authorize(&proof, Effect::Receipt(ACK)).await.unwrap();
        live.authorize(&proof, Effect::Settle(HIST)).await.unwrap();
        winner(&pool, &first, false, 0).await;
    }
    let mut clear = batch(2, 3);
    let at = clear.windows(3).position(|k| k == b"bt0").unwrap();
    clear[at + 11] += 10;
    assert!(
        live.commit(input(&clear, LIVE, 1, 60))
            .await
            .unwrap()
            .1
            .is_some()
    );
    let messages = outbox(&pool).await;
    assert_eq!(messages.len(), 5);
    assert_eq!(messages[3]["sq"], 2);
    assert_eq!(messages[4]["aid"], 1);
    assert_eq!(messages[4]["st"], "cleared");
    assert_eq!(messages[4]["t"], BASE + 10);
    assert_eq!(messages[4]["v"], 3);
    // No new unknown-ID event, alarm or receipt from historical evaluation.
    assert_eq!(
        sqlx::query_scalar!(
            r#"
        SELECT n.equipment::text AS "equipment!"
        FROM ingestion.canrover_normalisations n
            JOIN ingestion.canrover_events e USING (tenant_id, message_id)
        WHERE e.tenant_id = 'tenant-a'
            AND e.ring_sequence = 2
        "#
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        "[]"
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
#[ignore = "requires candidate release workers and combined synthetic component"]
async fn admitted_worker_resolves_pinned_batches(pool: PgPool) {
    let (mapping, policy, workers) = admit(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let worker = IsolatedLive::new(pool.clone(), workers.join("fleetiq-protocol-live"));
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &worker,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let anchor = hex(include_str!("../../../../../../canrover/tests/fixtures/anchor.hex").trim());
    assert!(
        live.commit(delivery(&anchor, 1_798_105_687_901))
            .await
            .unwrap()
            .1
            .is_some()
    );
    let history = hex(include_str!(
        "../../../../../../../contracts/mqtt/canrover/v1/battery/tlm-battery-raw-hist-unsynced.hex"
    )
    .trim());
    let current = hex(include_str!(
        "../../../../../../../contracts/mqtt/canrover/v1/battery/tlm-battery-raw.hex"
    )
    .trim());
    let history_ack = live
        .commit(Delivery {
            topic: HIST,
            ..delivery(&history, 1_798_105_690_700)
        })
        .await
        .unwrap()
        .1
        .unwrap();
    let recovered = recovery();
    let recovery_reply = live
        .commit(input(
            &recovered,
            "fms/v1/demo/dev/CR1-000017/recover",
            1,
            500,
        ))
        .await
        .unwrap()
        .1
        .unwrap();
    assert_eq!(history_ack, recovery_reply);
    assert_eq!(
        history_ack,
        hex(concat!(
            "a3626d746361636b6270768201006461636b738185617419019b19423668616363657074656450",
            "29f073ee3725646c5dbd6588c4236d1e"
        ))
    );
    for (name, qos) in [("T2-live", 0), ("T2-live", 1), ("T3-no-clock", 1)] {
        let wire = vector(name, "publish_cbor_hex");
        let (proof, reply) = live.commit(input(&wire, LIVE, qos, 600)).await.unwrap();
        if qos == 0 {
            assert!(reply.is_none());
            assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
        } else {
            assert_eq!(reply.unwrap(), history_ack);
        }
    }
    let conflict = vector("T4-conflict", "publish_cbor_hex");
    let (_, reply) = live.commit(input(&conflict, LIVE, 1, 700)).await.unwrap();
    assert_eq!(
        reply.unwrap(),
        hex(concat!(
            "a3626d746361636b6270768201006461636b738185617419019b1942366b71756172616e74696e656450",
            "81dea20c86a8480633023288806194a1"
        ))
    );

    assert!(
        live.commit(input(&current, LIVE, 1, 10_900))
            .await
            .unwrap()
            .1
            .is_some()
    );
    let messages = outbox(&pool).await;
    assert_eq!(messages.len(), 2);
    let estimated = &messages[0];
    assert_eq!(estimated["t0"], 1_798_100_018_500_u64);
    assert_eq!(
        estimated["tq"],
        serde_json::json!({"src": "est", "lo": 1_798_100_000_000_u64, "hi": 1_798_105_668_000_u64})
    );
    assert_eq!(estimated["history"], true);
    assert_eq!(estimated["samples"][7]["v"], "12345.5");
    let direct = &messages[1];
    assert_eq!(direct["samples"].as_array().unwrap().len(), 22);
    assert_eq!(direct["samples"][2]["v"], "-42.5");
    assert_eq!(direct["samples"][13]["q"], 3);
    assert_eq!(direct["samples"][13]["v"], serde_json::Value::Null);
    assert_eq!(direct["frames"][7]["t"], BASE + 5006);
    assert!(direct["pos_cbor"].is_array());
}

fn recovery() -> Vec<u8> {
    hex(concat!(
        "a7616219019b626d74677265636f766572627076820100627371194236637261775874",
        "a7616219019b617081a361668484190301004813e000789e4200ff183284190302024802",
        "5807083fe2010018328419030304450c760c6b4318328419040406410205636275730063",
        "737263626131626d30194844626d7463746c6d627076820100627371194236627471a163",
        "737263646e6f6e656472696e676174666469676573745029f073ee3725646c5dbd6588c4236d1e"
    ))
}

const RECOVER: &str = "fms/v1/demo/dev/CR1-000017/recover";

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
#[ignore = "requires candidate release workers and combined synthetic component"]
async fn admitted_worker_preserves_the_recovery_wrapper_as_first_copy(pool: PgPool) {
    let (mapping, policy, workers) = admit(&pool).await;
    let original = recovery();
    let mut replies = Vec::new();
    for (topic, bytes) in [
        (RECOVER, original.clone()),
        (LIVE, vector("T2-live", "publish_cbor_hex")),
    ] {
        let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
        let worker = IsolatedLive::new(pool.clone(), workers.join("fleetiq-protocol-live"));
        let mut live = with_worker(
            &pool,
            &mut host,
            &mapping,
            &policy,
            reject_snapshot,
            &worker,
        );
        live.records = telemetry();
        live.subscribed(topic == LIVE).await.unwrap();
        replies.push(
            live.commit(input(&bytes, topic, 1, 100))
                .await
                .unwrap()
                .1
                .unwrap(),
        );
        if topic == LIVE {
            // A new winner must revalidate the saved inner frame on restart.
            live.commit(input(&batch(1, 4), LIVE, 1, 200))
                .await
                .unwrap();
        }
    }
    assert_eq!(replies[0], replies[1]);
    let row: (Vec<u8>, Option<i64>, bool, String) = sqlx::query_as(indoc::indoc! {r"
        SELECT payload,
            published_at_ms,
            history,
            topic
        FROM ingestion.canrover_events
            JOIN ingestion.accepted_messages USING (tenant_id, message_id)
        WHERE tenant_id = 'tenant-a'
            AND boot = 411
        "})
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row, (original, None, false, RECOVER.to_owned()));
    let messages = outbox(&pool).await;
    assert_eq!(messages[0]["history"], false);
    assert_eq!(messages[0]["tq"]["src"], "est");
    assert_eq!(messages.iter().filter(|m| m["b"] == 411).count(), 1);
}

fn one_frame(sequence: u8, at: u64, frame: &[u8]) -> Vec<u8> {
    let mut raw = b"\xa7ab\x01ap\x81\xa3af\x81".to_vec();
    raw.extend(frame);
    raw.extend(b"cbus\x00csrcba1bmtctlmbpv\x82\x01\x00bsq");
    raw.push(sequence);
    raw.extend(b"bt0\x1b");
    raw.extend((BASE + at).to_be_bytes());
    raw.extend(b"btq\xa2cage\x01csrcdgnss");
    raw
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
#[ignore = "requires candidate release workers and combined synthetic component"]
async fn admitted_worker_includes_a_diagnostic_winner_in_the_timeline_once(pool: PgPool) {
    let (mapping, policy, workers) = admit(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let worker = IsolatedLive::new(pool.clone(), workers.join("fleetiq-protocol-live"));
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &worker,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let now = one_frame(3, 100, &hex("8419030100470000000026410001"));
    let mut earlier = one_frame(1, 50, &hex("8419030100470000000027410001"));
    earlier.splice(4..4, *b"ah\xf5");
    earlier[0] += 1;
    live.commit(input(&now, LIVE, 1, 110)).await.unwrap();
    live.commit(input(&earlier, HIST, 1, 120)).await.unwrap();
    assert_eq!(outbox(&pool).await.len(), 3);
    let mut diag = vector("T5-diagnostics", "publish_cbor_hex");
    let at = diag
        .windows(5)
        .position(|k| k == b"ab\x19\x01\x9c")
        .unwrap();
    diag.splice(at..at + 5, *b"ab\x01");
    let at = diag.windows(6).position(|k| k == b"bsq\x19C(").unwrap();
    diag.splice(at..at + 6, *b"bsq\x02");
    for _ in 0..2 {
        let (_, reply) = live
            .commit(input(&diag, "fms/v1/demo/dev/CR1-000017/diag", 1, 130))
            .await
            .unwrap();
        assert!(reply.is_some());
        assert_eq!(counts(&pool).await, (3, 3, 1, 0));
        let messages = outbox(&pool).await;
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[1]["t"], BASE + 100);
        assert_eq!(messages[3]["t"], BASE + 50);
        assert_eq!(messages[3]["aid"], messages[1]["aid"]);
        // An earlier start replaces the current activation with the same aid.
        assert_eq!(messages[3]["st"], "active");
        assert_eq!(messages[3]["history"], false);
    }
    let next = one_frame(4, 150, &hex("84190302004001"));
    live.commit(input(&next, LIVE, 1, 160)).await.unwrap();
    assert_eq!(outbox(&pool).await.len(), 5);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
#[ignore = "requires candidate release workers and combined synthetic component"]
async fn admitted_worker_restores_matched_timing_and_keeps_sparse_loss_once(pool: PgPool) {
    use fleetiq_canrover::battery::equipment::{Cadence, Template};
    let (mapping, policy, workers) = admit(&pool).await;
    let entries = [(
        0x404,
        Cadence::OnChange {
            keep_alive_ms: 10_000,
        },
    )];
    let template = Template {
        name: "lab",
        version: 1,
        crc: 0x4683_4516,
        entries: &entries,
    };
    for sequence in 1..=3 {
        let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
        let worker = IsolatedLive::new(pool.clone(), workers.join("fleetiq-protocol-live"));
        let mut live = with_worker(
            &pool,
            &mut host,
            &mapping,
            &policy,
            reject_snapshot,
            &worker,
        );
        live.records = Records::Telemetry {
            provisioned: UnixTimeMillis::new(1_798_100_000_000),
            template: Some(template),
        };
        live.stage_snapshot = None;
        live.subscribed(sequence > 1).await.unwrap();
        if sequence != 2 {
            let metadata = if sequence == 1 {
                super::super::state::example("meta")
            } else {
                super::super::state::without_slots()
            };
            live.commit(Delivery {
                retained: true,
                ..input(&metadata, "fms/v1/demo/dev/CR1-000017/meta", 1, 10)
            })
            .await
            .unwrap();
        }
        let raw = if sequence == 1 {
            one_frame(sequence, 0, &hex("8419040400410301"))
        } else {
            one_frame(
                sequence,
                30_000 + u64::from(sequence),
                &hex("84190302004001"),
            )
        };
        live.commit(input(&raw, LIVE, 1, 32_000)).await.unwrap();
    }
    let messages = outbox(&pool).await;
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0]["lost"], serde_json::json!([]));
    assert_eq!(messages[1]["lost"], serde_json::json!([[10, 0, null, 5]]));
    assert_eq!(messages[2]["lost"], serde_json::json!([]));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
#[ignore = "requires candidate release workers and combined synthetic component"]
async fn admitted_worker_reinterprets_retained_inputs_without_losing_prior_corrections(
    pool: PgPool,
) {
    use fleetiq_ingestion::mqtt::canrover::Norm;
    use std::num::NonZeroU32;
    let (mut mapping, mut policy, workers) = admit(&pool).await;
    mapping.norm.insert(Norm::Telemetry);
    policy.grants.push(Grant {
        peer: mapping.normaliser.clone(),
        topic: "fms/v1/demo/norm/CR1-000017/tlm".into(),
        access: Access::Publish,
    });
    let worker = IsolatedLive::new(pool.clone(), workers.join("fleetiq-protocol-live"));
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &worker,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let wrapper = recovery();
    live.commit(input(&wrapper, RECOVER, 1, 100)).await.unwrap();
    let mut history = hex(include_str!(
        "../../../../../../../contracts/mqtt/canrover/v1/battery/tlm-battery-raw-hist-unsynced.hex"
    )
    .trim());
    history[5] = 0x9c;
    live.commit(input(&history, HIST, 1, 150)).await.unwrap();
    let first = outbox(&pool).await;
    assert_eq!(first.len(), 2);
    for body in &first {
        assert_eq!(body["samples"][3]["v"], 26);
        assert_eq!(body["tq"]["src"], "est");
    }
    let old = NonZeroU32::new(411).unwrap();
    let current = NonZeroU32::new(412).unwrap();
    for _ in 0..2 {
        let permit = live
            .host
            .adapter_permit(live.session.as_ref().unwrap())
            .unwrap();
        assert_eq!(
            normaliser::correct(
                &pool,
                &permit,
                old,
                16_950,
                CanroverCorrection::ExampleBatteryV2,
                16_384,
                &worker
            )
            .await
            .unwrap(),
            2
        );
    }
    let anchor = hex(include_str!("../../../../../../canrover/tests/fixtures/anchor.hex").trim());
    live.commit(delivery(&anchor, BASE + 200)).await.unwrap();
    let permit = live
        .host
        .adapter_permit(live.session.as_ref().unwrap())
        .unwrap();
    for _ in 0..2 {
        normaliser::refresh_times(&pool, &permit, 16_384, &worker)
            .await
            .unwrap();
        assert_eq!(
            normaliser::correct(
                &pool,
                &permit,
                current,
                16_950,
                CanroverCorrection::ExampleBatteryV2,
                16_384,
                &worker
            )
            .await
            .unwrap(),
            3
        );
    }
    let rows = sqlx::query!(
        r#"
        SELECT e.boot,
            m.payload,
            m.received_at_ms,
            c.rev,
            c.context AS "context!",
            c.body AS "body!"
        FROM ingestion.canrover_corrections c
            JOIN ingestion.canrover_events e USING (tenant_id, message_id)
            JOIN ingestion.accepted_messages m USING (tenant_id, message_id)
        WHERE c.tenant_id = 'tenant-a'
        ORDER BY e.boot,
            c.rev
        "#
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 4);
    for (row, rev) in rows.iter().zip([2, 3, 2, 3]) {
        assert_eq!(row.rev, rev);
        let recovered = row.boot == 411;
        assert_eq!(
            row.payload,
            if recovered { &wrapper } else { &history }.as_slice()
        );
        assert_eq!(
            row.received_at_ms,
            if recovered {
                1_798_106_400_100
            } else {
                1_798_106_400_150
            }
        );
        assert_eq!(row.body["history"], !recovered);
        if rev == 3 || recovered {
            assert_eq!(row.body["cat"], "b5a1faa0f7f14870");
            assert_eq!(row.body["samples"][3]["v"], 24);
            assert_eq!(
                row.context["worker"]["turn"]["outputs"][3]["value"]["Integer"],
                24
            );
        } else {
            assert_eq!(row.body["cat"], "778f39368af46d84");
            assert_eq!(row.body["samples"][3]["v"], 26);
        }
        if recovered {
            let hi = if rev == 2 {
                BASE + 100
            } else {
                1_798_105_668_000
            };
            assert_eq!(row.body["tq"]["hi"], hi);
        } else {
            assert_eq!(row.body["t0"], 1_798_105_686_500_u64);
            assert_eq!(row.body["frames"][3]["t"], 1_798_105_686_506_u64);
            assert_eq!(row.body["tq"]["anchor_sequence"], 1130);
        }
    }
    assert_eq!(outbox(&pool).await, first);
    assert_eq!(counts(&pool).await, (3, 3, 1, 0));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
#[ignore = "requires candidate release workers and combined synthetic component"]
async fn admitted_worker_exposes_the_pinned_voltage_through_inspect(pool: PgPool) {
    use super::inspect::{HISTORY, drain_semantics_and_project_once, inspector, read};
    use fleetiq_history::SemanticTick::{Completed, Unresolved};
    let (mapping, policy, workers) = admit(&pool).await;
    let app = inspector(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let worker = IsolatedLive::new(pool.clone(), workers.join("fleetiq-protocol-live"));
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &worker,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let raw = hex(include_str!(
        "../../../../../../../contracts/mqtt/canrover/v1/battery/tlm-battery-raw.hex"
    )
    .trim());
    assert!(
        live.commit(input(&raw, LIVE, 1, 10_900))
            .await
            .unwrap()
            .1
            .is_some()
    );

    let mut expected = [Unresolved; 21];
    for index in [1, 10, 12, 20] {
        expected[index] = Completed;
    }
    drain_semantics_and_project_once(&pool, &expected).await;
    for (asset, acquired) in [
        ("original", "1798106400000"),
        ("replacement", "1798106405000"),
    ] {
        let snapshot = read(&app, asset, "voltage", "current").await;
        let change = &snapshot["items"][0]["change"];
        assert_eq!(change["event_at_ms"], acquired);
        assert_eq!(change["value"]["value"], "51.1200");
        assert_eq!(change["quality"], "good");
        let page = read(&app, asset, "voltage", HISTORY).await;
        assert_eq!(page["changes"], serde_json::json!([change]));
    }
}
