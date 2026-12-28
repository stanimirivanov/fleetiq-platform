use super::super::super::sequences::report;
use super::*;

use fleetiq_ingestion::mqtt::canrover::Ring;
use fleetiq_postgres::{
    BatchTime, BootPublication, CanroverContext, CanroverPlan, CanroverTime, CanroverTurn,
    RecordDisposition,
};
use serde_json::json;

fn legacy_turn(
    context: &CanroverContext,
    consumed: usize,
) -> Result<CanroverTurn, MqttAuthorizationError> {
    let Some(BatchTime::Anchored { t0, witness }) = context.time else {
        return Err(MqttAuthorizationError::Denied);
    };
    let tq = json!({"anchor_sequence": witness});
    let revision = json!({
        "mt":"tlm","rev":1,"src":"a1","bus":0,"cat":"778f39368af46d84",
        "history":false,"b":412,"sq":2,"t0":t0,"tq":tq,"lost":[],"pos_cbor":null,
        "frames":[{"id":1028,"dt":0,"data":[4],"n":1,"fl":null}],
        "samples":[{"i":10,"frame":0,"dt":0,"q":0,"v":4}]
    });
    let alarm = json!({"mt":"alm","k":"battery.fault","sev":3,"src":"a1","aid":1,
        "by":"equip","st":"active","history":false,"t":t0,"tq":tq,"v":4});
    CanroverTurn::new(
        json!({
            "version":1,"artifact":vec![0u8;32],"template":null,
            "resolution":{"t0":t0,"basis":{"source":"anchored","witness":witness}},
            "worker":{"execution":replay_fingerprint(),"turn":{"state":[],"replies":[],"identity":null,
                "outputs":[],"consumed":consumed}}
        }),
        json!([alarm]),
        Some(revision.clone()),
        vec![revision, alarm],
    )
}

const END: u64 = 4_102_444_800_000;

fn status(bytes: &[u8], at: u64) -> Delivery<'_> {
    Delivery {
        topic: "fms/v1/demo/dev/CR1-000017/status",
        retained: true,
        ..delivery(bytes, at)
    }
}

async fn historical(pool: &PgPool, mapping: &Mapping, policy: &BrokerPolicy) {
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(pool, &mut host, mapping, policy, reject_snapshot, &Unsynced);
    live.records = telemetry();
    live.stage_snapshot = None;
    live.subscribed(false).await.unwrap();
    let witness =
        hex(include_str!("../../../../../../../canrover/tests/fixtures/anchor.hex").trim());
    let batch = hex(concat!(
        "a7616219019c617081a36166818419040400410401636275730063737263626131",
        "626d300a626d7463746c6d62707682010062737102627471a163737263646e6f6e65"
    ));
    live.commit(delivery(&witness, BASE)).await.unwrap();
    live.commit(input(
        &vector("T5-diagnostics", "publish_cbor_hex"),
        "fms/v1/demo/dev/CR1-000017/diag",
        1,
        150,
    ))
    .await
    .unwrap();
    let candidate = live
        .host
        .resolve(
            &live.routing,
            live.session.as_ref().unwrap(),
            Publication {
                topic: LIVE,
                qos: 0,
                retained: false,
            },
        )
        .await
        .unwrap();
    let route = &mapping.route.route;
    let boot = std::num::NonZeroU32::new(412).unwrap();
    let id = Ring::Telemetry
        .message_id(
            &route.tenant_id,
            &route.device_asset_id,
            &mapping.org,
            &mapping.device.client_id,
            boot,
            2,
        )
        .unwrap();
    let record = BootPublication {
        id: &id,
        boot,
        sequence: 2,
        received: UnixTimeMillis::new(1_798_106_400_050),
        payload: &batch,
        history: false,
        stable: &batch,
        time: Some(CanroverTime {
            clock: "none",
            source_ms: 10,
            age: None,
            anchor: None,
            published_ms: None,
        }),
    };
    let plan = CanroverPlan {
        provisioned: UnixTimeMillis::new(1_798_100_000_000),
        offsets: &[0],
        evaluate: |context: CanroverContext| legacy_turn(&context, batch.len()),
    };
    let (tx, _) = record
        .stage_with_normaliser(
            pool,
            &candidate,
            Ring::Telemetry,
            Some(RecordDisposition::Batch),
            |_, bytes, _, stable, _| {
                (bytes == batch && stable == batch).then_some(RecordDisposition::Batch)
            },
            Some(plan),
        )
        .await
        .unwrap();
    live.host
        .commit(candidate, Some(&mapping.device.client_id), tx)
        .await
        .unwrap();
    for (up, n) in [(1, 0), (2, 0), (3, 1), (4, 1), (5, 2), (6, 2)] {
        let range = [0x82, n, n];
        live.commit(status(&report(413, up, &range, &range), 200))
            .await
            .unwrap();
    }
}

#[sqlx::test(migrations = false)]
async fn migrate_71_to_72_keeps_legacy_anchor_and_both_historical_orders(pool: PgPool) {
    for migration in fleetiq_postgres::MIGRATOR
        .iter()
        .filter(|m| m.version <= 71)
    {
        sqlx::raw_sql(migration.sql.clone())
            .execute(&pool)
            .await
            .unwrap();
    }
    let (mapping, policy) = provision_sender(&pool).await;
    historical(&pool, &mapping, &policy).await;
    let original = outbox(&pool).await;
    assert_eq!(original.len(), 2);
    assert!(original[1]["tq"].get("anchor_boot").is_none());
    let empty: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM ingestion.canrover_normalisations WHERE message_count = 0",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(empty, 1);
    let next = fleetiq_postgres::MIGRATOR
        .iter()
        .find(|m| m.version == 72)
        .unwrap();
    sqlx::raw_sql(next.sql.clone())
        .execute(&pool)
        .await
        .unwrap();
    let queued = || async {
        sqlx::query_as::<_, (i64, Option<String>, i32, i32)>(indoc::indoc! { r"
            SELECT publication_id,
                ring,
                ordinal,
                message_count
            FROM ingestion.canrover_publications
            ORDER BY publication_id
            " })
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let backfill = queued().await;
    assert_eq!(
        backfill,
        [
            (1, Some("e".into()), 0, 1),
            (2, Some("t".into()), 0, 1),
            (3, Some("e".into()), 0, 1),
            (4, Some("t".into()), 0, 1),
            (5, None, 0, 2),
        ]
    );
    let correction = fleetiq_postgres::MIGRATOR
        .iter()
        .find(|m| m.version == 73)
        .unwrap();
    sqlx::raw_sql(correction.sql.clone())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(queued().await, backfill);
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(true).await.unwrap();
    let permit = || {
        live.host
            .adapter_permit(live.session.as_ref().unwrap())
            .unwrap()
    };
    let sender = PostgresIngestionDiagnostics::new(pool.clone())
        .begin_canrover_connection(permit())
        .await
        .unwrap();
    sender.subscribed(permit()).await.unwrap();
    let mut previous = 0;
    for (n, ring) in [(0, "e"), (0, "t"), (1, "e"), (1, "t")] {
        let loss = sender.pending(permit()).await.unwrap().unwrap();
        let body = loss.body();
        assert_eq!(body["d"], serde_json::json!({"ring":ring,"sq":[[n,n]]}));
        let t = body["t"].as_u64().unwrap();
        let lo = body["tq"]["lo"].as_u64().unwrap();
        assert!((1_577_836_800_000..=END).contains(&lo));
        assert_eq!(body["tq"]["hi"], t);
        assert!(lo <= t && t <= END);
        if ring == "e" {
            assert!(t > previous);
            previous = t;
        }
        assert_eq!(
            sender.pending(permit()).await.unwrap().unwrap().body(),
            body
        );
        loss.acknowledge().await.unwrap();
    }
    for kind in ["tlm", "alm"] {
        let item = sender.pending(permit()).await.unwrap().unwrap();
        assert_eq!(item.body()["mt"], kind);
        assert_eq!(item.body()["tq"], serde_json::json!({"src":"gnss","age":1}));
        normaliser::encode(item.body()).unwrap();
        item.acknowledge().await.unwrap();
    }
    assert!(sender.pending(permit()).await.unwrap().is_none());
    assert_eq!(outbox(&pool).await, original);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn a_loss_cannot_consume_the_millisecond_after_the_end_of_the_profile(pool: PgPool) {
    let (mapping, policy) = provision_sender(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let empty = [0x82, 0, 0];
    for (up, n) in [(1, 0), (2, 0), (3, 1), (4, 1), (5, 2)] {
        live.commit(status(&report(413, up, &[0x82, n, n], &empty), END))
            .await
            .unwrap();
    }
    let result = live
        .commit(status(&report(413, 6, &[0x82, 2, 2], &empty), END))
        .await;
    assert!(result.is_err());
    let times: Vec<i64> =
        sqlx::query_scalar("SELECT event_ms FROM ingestion.canrover_publications")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(times, [i64::try_from(END).unwrap()]);
}
