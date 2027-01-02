use super::*;
use fleetiq_domain::{AssetId, TenantId, UnixTimeMillis};
use fleetiq_ingestion::{
    tcp_catalogue::Observations,
    tcp_custody::{Claim, Proposal, RecordCopy, RecordCustody},
};
use fleetiq_protocol_host::record::{Phase, Preflight, expected_packet, preflight};
use serde_json::Value;

async fn assign(pool: &PgPool, catalogue: i16, uncertainty: i32) {
    sqlx::query(include_str!("assignment.sql"))
        .bind(catalogue)
        .bind(uncertainty)
        .execute(pool)
        .await
        .unwrap();
}

async fn totals(pool: &PgPool, expected: (i64, i64, Option<bool>)) {
    let actual: (i64, i64, Option<bool>) = sqlx::query_as(include_str!("totals.sql"))
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(actual, expected);
}

async fn start_catalogue(pool: &PgPool) -> (Child, TcpStream) {
    let (child, mut peer) = start_profile(pool, "isolated-catalogue").await;
    peer.write_all(&vector("hello")).await.unwrap();
    reply(&mut peer, "welcome").await;
    (child, peer)
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn faults_withhold_receipts_then_replay_one_publication(pool: PgPool) {
    provision(&pool).await;
    assign(&pool, 1, 0).await;
    sqlx::raw_sql(include_str!("fault.sql"))
        .execute(&pool)
        .await
        .unwrap();
    timeout(Duration::from_secs(90), async {
        let (child, mut peer) = start_catalogue(&pool).await;
        let packet = vector("two_buses");
        for table in [
            "tcp_record_copies",
            "tcp_pending_interpretations",
            "tcp_decode_revisions",
            "tcp_decode_publications",
        ] {
            sqlx::query("INSERT INTO fail_at VALUES ( $1)")
                .bind(table)
                .execute(&pool)
                .await
                .unwrap();
            peer.write_all(&packet).await.unwrap();
            peer.write_all(&vector("ping")).await.unwrap();
            reply(&mut peer, "pong").await;
            counts(&pool, (0, 0, 0)).await;
            totals(&pool, (0, 0, None)).await;
            sqlx::query("DELETE FROM fail_at")
                .execute(&pool)
                .await
                .unwrap();
        }
        peer.write_all(&packet).await.unwrap();
        reply(&mut peer, "two_buses_receipt").await;
        stop(child).await;
        assign(&pool, 2, 0).await;
        let (child, mut peer) = start_catalogue(&pool).await;
        peer.write_all(&packet).await.unwrap();
        reply(&mut peer, "two_buses_receipt").await;
        counts(&pool, (1, 1, 0)).await;
        totals(&pool, (1, 1, Some(true))).await;
        let samples: Value = sqlx::query_scalar("SELECT samples FROM ingestion.tcp_latest_decode")
            .fetch_one(&pool)
            .await
            .unwrap();
        // 0x13f8 = 5112 units. CAN1 has the same ID but a different format.
        assert_eq!(samples[0]["bench_level_half_units"], 10224);
        assert_eq!(samples[1]["quality"], "unknown_frame");
        assert_eq!(samples[1]["capture_ms"], 1_700_000_000_005_i64);
        assert_eq!(
            (samples[1]["start"].as_u64(), samples[1]["end"].as_u64()),
            (Some(68), Some(80))
        );
        let row: (i64, Vec<u8>, Vec<u8>, i64, sqlx::types::Json<RecordPins>) =
            sqlx::query_as(include_str!("evidence.sql"))
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(row.1, &packet[14..94]);
        stop(child).await;
    })
    .await
    .unwrap();
}

fn observations(packet: &[u8]) -> Observations<'_> {
    let Preflight::Ready(checked) = preflight(packet, Phase::Authorized) else {
        panic!()
    };
    let items = checked
        .telemetry(&expected_packet(packet).unwrap())
        .unwrap();
    Observations::decode(items[0]).unwrap()
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn stale_assignment_ambiguous_time_and_concurrent_corrections(pool: PgPool) {
    seed(&pool).await;
    let owner = fixture::claim(&pool).await;
    let custody = owner.custody();
    let tenant = TenantId::new("tenant-a").unwrap();
    let device = AssetId::new("device-a").unwrap();
    let packet = vector("two_buses");
    let copy = RecordCopy::new(&tenant, &device, &packet[14..94]).unwrap();
    let proposal = Proposal {
        pin: fixture::pin(),
        period: Some(0),
        received_at: UnixTimeMillis::new(1),
    };
    let claims = [Claim::valid(copy, &proposal)];
    let prepare = || custody.prepare_bench(copy, &proposal.pin, observations(&packet));
    let unbound = prepare().await.unwrap();
    assign(&pool, 1, 1).await;
    assert!(custody.settle_bench(&claims, 0, &unbound).await.is_err());
    counts(&pool, (0, 0, 0)).await;
    let uncertain = prepare().await.unwrap();
    let original = custody.settle_bench(&claims, 0, &uncertain).await.unwrap();
    totals(&pool, (1, 0, None)).await;
    assign(&pool, 1, 0).await;
    let plan = prepare().await.unwrap();
    let (left, right) = tokio::join!(
        custody.correct_bench(&plan, 1),
        custody.correct_bench(&plan, 1)
    );
    assert_ne!(left.is_ok(), right.is_ok());
    totals(&pool, (2, 1, Some(true))).await;
    assign(&pool, 2, 0).await;
    let corrected = prepare().await.unwrap();
    assert!(custody.correct_bench(&corrected, 1).await.is_err());
    custody.correct_bench(&corrected, 2).await.unwrap();
    totals(&pool, (3, 2, Some(false))).await;
    let history: Vec<Value> = sqlx::query_scalar(
        "SELECT samples FROM ingestion.tcp_decode_revisions ORDER BY recorded_at",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(history[0][0]["quality"], "ambiguous_time");
    assert_eq!(history[1][0]["bench_level_half_units"], 10224);
    assert_eq!(history[2][0]["bench_level_half_units"], 5112);
    let first = custody.lookup(copy).await.unwrap().unwrap();
    let as_of: Value = sqlx::query_scalar(include_str!("as_of.sql"))
        .bind(first.work_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(as_of, history[1]);
    assert_eq!(custody.outcome(copy).await.unwrap(), Some(original));
    counts(&pool, (1, 1, 0)).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn unbound_rebased_samples_and_historical_acquisition(pool: PgPool) {
    provision(&pool).await;
    timeout(Duration::from_secs(60),async {
        let (child,mut peer)=start_catalogue(&pool).await;
        let boundaries:Value=serde_json::from_str(include_str!(
            "../../../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/boundaries.json"
        )).unwrap();
        let data=hex(&boundaries["packets"].as_array().unwrap().iter().find(|p| p["name"]=="fd_rebase").unwrap()["hex"]);
        peer.write_all(&data).await.unwrap();
        let end=14+usize::from(u16::from_be_bytes([data[12],data[13]]));
        receipt(&mut peer,&data[14..end],0).await;
        receipt(&mut peer,&data[end+2..data.len()-5],0).await;
        totals(&pool,(2,0,None)).await;
        let rows: Vec<Value> = sqlx::query_scalar("SELECT samples FROM ingestion.tcp_latest_decode ORDER BY copy_id").fetch_all(&pool).await.unwrap();
        let samples:Vec<_>=rows.iter().flat_map(|row| row.as_array().unwrap()).collect();
        assert_eq!(samples.len(),13);
        let first = samples[0]["capture_ms"].as_u64().unwrap();
        for (i,sample) in (0u64..).zip(samples) {
            assert_eq!(sample["quality"],"unbound");
            assert_eq!(sample["capture_ms"],first+i);
            assert_eq!(sample["config_ref"],17);
        }
        assign(&pool,1,0).await;
        let suite:Value=serde_json::from_str(include_str!(
            "../../../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/acquisition.json"
        )).unwrap();
        let input=hex(&suite["cases"].as_array().unwrap().iter().find(|c| c["name"]=="cross_order").unwrap()["hex"]);
        peer.write_all(&input).await.unwrap();
        receipt(&mut peer,&input[14..input.len()-5],0).await;
        totals(&pool,(3,1,Some(false))).await;
        let latest:Value=sqlx::query_scalar("SELECT samples FROM ingestion.tcp_latest_decode WHERE assignment IS NOT NULL").fetch_one(&pool).await.unwrap();
        assert_eq!(latest[0]["config_ref"],23);
        assert_eq!(latest[1]["config_ref"],17);
        assert_eq!(latest[1]["bench_level_half_units"],34);
        stop(child).await;
    }).await.unwrap();
}
