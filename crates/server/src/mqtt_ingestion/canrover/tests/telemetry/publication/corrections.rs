mod constraints;
mod durability;
mod inspect;
use super::*;
use fleetiq_canrover::battery::Catalogue;
use serde_json::json;
use std::num::NonZeroU32;

const BOOT: NonZeroU32 = NonZeroU32::new(412).unwrap();

fn estimated() -> Vec<u8> {
    hex(concat!(
        "a7616219019c617081a36166818419040400410401636275730063737263626131",
        "626d300a626d7463746c6d62707682010062737102627471a163737263646e6f6e65"
    ))
}

fn witness() -> Vec<u8> {
    hex(include_str!("../../../../../../../canrover/tests/fixtures/anchor.hex").trim())
}

impl normaliser::HistoricalTurn for Unsynced {
    async fn interpret(
        &self,
        release: &ProtocolPackageRelease,
        payload: &[u8],
        catalogue: Catalogue,
    ) -> Result<(LiveRequest, LiveResponse), Failure> {
        let (mut request, LiveDisposition::Processed(mut response)) =
            self.execute(release, payload).await?
        else {
            return Err(Rejected);
        };
        request.state = catalogue.selector().into();
        response
            .turn
            .as_mut()
            .unwrap()
            .state
            .clone_from(&request.state);
        Ok((request, response))
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn late_anchor_appends_one_revision_without_reopening_the_alarm(pool: PgPool) {
    let (mapping, policy) = provision_sender(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &Unsynced,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let raw = estimated();
    let (_, reply) = live.commit(input(&raw, LIVE, 0, 50)).await.unwrap();
    assert!(reply.is_none());
    let first = outbox(&pool).await;
    assert_eq!(first.len(), 2);
    assert_eq!(first[0]["tq"]["src"], "est");
    assert_eq!(first[1]["st"], "active");
    live.commit(delivery(&witness(), BASE + 100)).await.unwrap();
    let permit = || {
        live.host
            .adapter_permit(live.session.as_ref().unwrap())
            .unwrap()
    };
    for _ in 0..2 {
        let rev = normaliser::correct(
            &pool,
            &permit(),
            BOOT,
            2,
            CanroverCorrection::Clock,
            16_384,
            &Unsynced,
        )
        .await
        .unwrap();
        assert_eq!(rev, 2);
    }
    assert_eq!(outbox(&pool).await, first);
    assert_eq!(counts(&pool).await, (2, 2, 1, 0));
    let sender = PostgresIngestionDiagnostics::new(pool.clone())
        .begin_canrover_connection(permit())
        .await
        .unwrap();
    sender.subscribed(permit()).await.unwrap();
    for body in first {
        let pending = sender.pending(permit()).await.unwrap().unwrap();
        assert_eq!(pending.body(), &body);
        pending.acknowledge().await.unwrap();
    }
    let pending = sender.pending(permit()).await.unwrap().unwrap();
    assert_eq!(pending.topic(), "fms/v1/demo/norm/CR1-000017/tlm");
    let corrected = pending.body();
    assert_eq!(corrected["rev"], 2);
    assert_eq!(corrected["tq"], json!({"src":"gnss","age":1}));
    assert_eq!(corrected["t0"], 1_798_105_668_010_u64);
    assert_eq!(corrected["frames"][0]["t"], 1_798_105_668_010_u64);
    assert_eq!(corrected["samples"][0]["v"], 4);
    normaliser::encode(corrected).unwrap();
    pending.acknowledge().await.unwrap();
    assert!(sender.pending(permit()).await.unwrap().is_none());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn refresh_tightens_neighboring_bounds_and_dates_every_batch_of_the_boot(pool: PgPool) {
    let (mapping, policy) = provision_sender(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &Unsynced,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let mut earlier = estimated();
    earlier[5] = 0x9b;
    let mut second = estimated();
    let at = second.windows(3).position(|k| k == b"bsq").unwrap();
    second[at + 3] = 3;
    for raw in [&earlier, &estimated(), &second] {
        let (_, reply) = live.commit(input(raw, LIVE, 0, 50)).await.unwrap();
        assert!(reply.is_none());
    }
    let first = outbox(&pool).await;
    live.commit(delivery(&witness(), BASE + 100)).await.unwrap();
    for _ in 0..2 {
        let permit = live
            .host
            .adapter_permit(live.session.as_ref().unwrap())
            .unwrap();
        normaliser::refresh_times(&pool, &permit, 16_384, &Unsynced)
            .await
            .unwrap();
    }
    let rows = sqlx::query_scalar!(
        r#"
        SELECT body AS "body!"
        FROM ingestion.canrover_latest_decoded
        WHERE tenant_id = 'tenant-a'
        ORDER BY body -> 'b',
            body -> 'sq'
        "#
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[0]["tq"],
        json!({"src":"est","lo":1_798_100_000_000_u64,"hi":1_798_105_668_000_u64})
    );
    assert_eq!(rows[0]["t0"], 1_798_100_000_010_u64);
    for row in &rows[1..] {
        assert_eq!(row["tq"], json!({"anchor_sequence":1130}));
        assert_eq!(row["t0"], 1_798_105_668_010_u64);
    }
    assert!(rows.iter().all(|row| row["rev"] == 2));
    assert_eq!(outbox(&pool).await, first);
}

struct Temperature;

fn measured(temperature: i64) -> Vec<fleetiq_protocol_sdk::replay_wire::ReplayOutput> {
    [
        ("battery.soc", "%", json!({"Decimal":"60"})),
        ("battery.voltage", "V", json!({"Decimal":"0"})),
        ("battery.current", "A", json!({"Decimal":"0"})),
        ("battery.temperature", "Cel", json!({"Integer":temperature})),
    ]
    .into_iter()
    .map(|(signal, unit, value)| {
        serde_json::from_value(json!({
            "endpoint":"a1","signal":signal,"unit":unit,"quality":"good","time":BASE,"value":value
        }))
        .unwrap()
    })
    .collect()
}

impl BootTurn for Temperature {
    async fn execute(
        &self,
        release: &ProtocolPackageRelease,
        payload: &[u8],
    ) -> Result<(LiveRequest, LiveDisposition), Failure> {
        let (request, mut disposition) = EmptyTurn.execute(release, payload).await?;
        if let LiveDisposition::Processed(response) = &mut disposition {
            response.turn.as_mut().unwrap().outputs = measured(27);
        }
        Ok((request, disposition))
    }
}

impl normaliser::HistoricalTurn for Temperature {
    async fn interpret(
        &self,
        release: &ProtocolPackageRelease,
        payload: &[u8],
        catalogue: Catalogue,
    ) -> Result<(LiveRequest, LiveResponse), Failure> {
        assert_eq!(catalogue, Catalogue::Corrected);
        let (mut request, LiveDisposition::Processed(mut response)) =
            EmptyTurn.execute(release, payload).await?
        else {
            return Err(Rejected);
        };
        request.state = b"b5a1faa0f7f14870".to_vec();
        let turn = response.turn.as_mut().unwrap();
        turn.state.clone_from(&request.state);
        turn.outputs = measured(25);
        Ok((request, response))
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn corrected_temperature_wins_over_a_delayed_original_delivery(pool: PgPool) {
    use fleetiq_canrover::StableBytes;
    let (mapping, policy) = provision_sender(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &Temperature,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let raw = hex(concat!(
        "a86162016168f5617081a361668184190301004600000000784301636275730063737263626131",
        "626d7463746c6d627076820100627371016274301b000001a2a77e4500627471a263616765016373726364676e7373"
    ));
    let receipt = live
        .commit(input(&raw, HIST, 1, 50))
        .await
        .unwrap()
        .1
        .unwrap();
    let permit = || {
        live.host
            .adapter_permit(live.session.as_ref().unwrap())
            .unwrap()
    };
    for _ in 0..2 {
        let rev = normaliser::correct(
            &pool,
            &permit(),
            NonZeroU32::MIN,
            1,
            CanroverCorrection::ExampleBatteryV2,
            16_384,
            &Temperature,
        )
        .await
        .unwrap();
        assert_eq!(rev, 2);
    }
    let sender = PostgresIngestionDiagnostics::new(pool.clone())
        .begin_canrover_connection(permit())
        .await
        .unwrap();
    sender.subscribed(permit()).await.unwrap();
    let mut deliveries = Vec::new();
    for expected in [
        concat!(
            "a8616201617081a3617384830000183c8301000083020000830300181b63636174703737386633393336386166343664383463737263626131",
            "626d7463746c6d627076820100627371016274301b000001a2a77e4500627471a263616765016373726364676e73736372657601"
        ),
        concat!(
            "a8616201617081a3617384830000183c8301000083020000830300181963636174706235613166616130663766313438373063737263626131",
            "626d7463746c6d627076820100627371016274301b000001a2a77e4500627471a263616765016373726364676e73736372657602"
        ),
    ] {
        let item = sender.pending(permit()).await.unwrap().unwrap();
        let wire = normaliser::encode(item.body()).unwrap();
        assert_eq!(&wire[4..7], b"ah\xf5");
        assert_eq!(
            StableBytes::from_publication(&wire).unwrap().as_bytes(),
            hex(expected)
        );
        deliveries.push(item.body().clone());
        item.acknowledge().await.unwrap();
    }
    assert!(sender.pending(permit()).await.unwrap().is_none());
    let mut received = std::collections::BTreeMap::new();
    for i in [1, 1, 0, 1, 0] {
        let body = &deliveries[i];
        let key = (body["b"].as_u64().unwrap(), body["sq"].as_u64().unwrap());
        let latest = received.entry(key).or_insert(body);
        if latest["rev"].as_u64().unwrap() < body["rev"].as_u64().unwrap() {
            *latest = body;
        }
    }
    assert_eq!(received.len(), 1);
    let latest = sqlx::query_scalar!(
        r#"
        SELECT body AS "body!"
        FROM ingestion.canrover_latest_decoded
        WHERE tenant_id = 'tenant-a'
        "#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(received[&(1, 1)], &latest);
    assert_eq!(latest["samples"][3]["v"], 25);
    assert_eq!(latest["samples"][3]["raw"], 67);
    assert_eq!(outbox(&pool).await[0]["samples"][3]["v"], 27);
    assert_eq!(
        live.commit(input(&raw, HIST, 1, 500))
            .await
            .unwrap()
            .1
            .unwrap(),
        receipt
    );
    assert_eq!(counts(&pool).await, (1, 1, 0, 0));
}
