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
    let recovered = hex(concat!(
        "a7616219019b626d74677265636f766572627076820100627371194236637261775874",
        "a7616219019b617081a361668484190301004813e000789e4200ff183284190302024802",
        "5807083fe2010018328419030304450c760c6b4318328419040406410205636275730063",
        "737263626131626d30194844626d7463746c6d627076820100627371194236627471a163",
        "737263646e6f6e656472696e676174666469676573745029f073ee3725646c5dbd6588c4236d1e"
    ));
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
