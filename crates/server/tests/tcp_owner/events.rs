use super::*;

macro_rules! suite {
    ($file:literal) => {
        serde_json::from_str::<serde_json::Value>(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/",
            $file
        )))
        .unwrap()
    };
}

async fn records(pool: &PgPool) -> (Child, TcpStream) {
    let (child, mut peer) = start_profile(pool, "isolated-records").await;
    peer.write_all(&vector("hello")).await.unwrap();
    reply(&mut peer, "welcome").await;
    (child, peer)
}

async fn exchange_bytes(peer: &mut TcpStream, input: &[u8], expected: &[u8]) {
    peer.write_all(input).await.unwrap();
    let mut actual = vec![0; expected.len()];
    peer.read_exact(&mut actual).await.unwrap();
    assert_eq!(actual, expected);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn late_activation_withheld_quarantine_and_exact_restart(pool: PgPool) {
    provision(&pool).await;
    timeout(Duration::from_secs(60), async {
        let suite = suite!("alarm.json");
        let alarms = &suite["packets"];
        let (child, mut peer) = records(&pool).await;
        let off = &alarms["passive_off"];
        let on = &alarms["passive_on"];
        let mixed = hex(&alarms["malformed_second"]["hex"]);
        exchange_bytes(&mut peer, &hex(&off["hex"]), &hex(&off["receipt_hex"])).await;
        sqlx::raw_sql(include_str!("reject.sql"))
            .execute(&pool)
            .await
            .unwrap();
        exchange_bytes(&mut peer, &mixed, &hex(&on["receipt_hex"])).await;
        // A PONG after the packet proves there was no second receipt.
        exchange_bytes(&mut peer, &vector("ping"), &vector("pong")).await;
        counts(&pool, (2, 2, 0)).await;
        stop(child).await;
        sqlx::query("ALTER TABLE ingestion.tcp_quarantine_alerts DROP CONSTRAINT test_failure")
            .execute(&pool)
            .await
            .unwrap();
        for _ in 0..2 {
            let (child, mut peer) = records(&pool).await;
            exchange_bytes(&mut peer, &mixed, &hex(&on["receipt_hex"])).await;
            receipt(&mut peer, &mixed[59..mixed.len() - 5], 1).await;
            exchange_bytes(&mut peer, &hex(&off["hex"]), &hex(&off["receipt_hex"])).await;
            counts(&pool, (3, 2, 1)).await;
            stop(child).await;
        }
        let bodies: Vec<Vec<u8>> = sqlx::query_scalar(include_str!("event_work.sql"))
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(
            bodies,
            [
                hex(&off["hex"])[14..57].to_vec(),
                hex(&on["hex"])[14..57].to_vec()
            ]
        );
    })
    .await
    .unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn loss_while_reporting_preserves_independent_evidence(pool: PgPool) {
    provision(&pool).await;
    timeout(Duration::from_secs(60), async {
        let suite = suite!("backpressure.json");
        let cases = suite["cases"].as_array().unwrap();
        let packet = |name| hex(&cases.iter().find(|c| c["name"] == name).unwrap()["hex"]);
        let (child, mut peer) = records(&pool).await;
        let mut expected = Vec::new();
        for name in [
            "frozen_report",
            "new_losses",
            "frozen_report",
            "sparse",
            "unknown_drop_count",
            "rx_unknown",
            "slot_loss",
            "record_error",
            "mutated_retry",
        ] {
            let bytes = packet(name);
            let body = &bytes[14..bytes.len() - 5];
            peer.write_all(&bytes).await.unwrap();
            let conflict = name == "mutated_retry";
            receipt(&mut peer, body, u8::from(conflict)).await;
            if !conflict && !expected.iter().any(|previous: &Vec<u8>| previous == body) {
                expected.push(body.to_vec());
            }
        }
        counts(&pool, (8, 7, 1)).await;
        let bodies: Vec<Vec<u8>> = sqlx::query_scalar(include_str!("event_work.sql"))
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(bodies, expected);
        exchange_bytes(
            &mut peer,
            &fixture::reset("event_reset"),
            &fixture::reset("event_reset_ack"),
        )
        .await;
        let event = fixture::reset("new_event_zero");
        peer.write_all(&event).await.unwrap();
        receipt(&mut peer, &event[14..event.len() - 5], 0).await;
        exchange_bytes(
            &mut peer,
            &vector("two_buses"),
            &vector("two_buses_receipt"),
        )
        .await;
        counts(&pool, (10, 9, 1)).await;
        stop(child).await;
    })
    .await
    .unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn delayed_anchor_keeps_empty_fd_projection_and_original(pool: PgPool) {
    provision(&pool).await;
    timeout(Duration::from_secs(60), async {
        let (child, mut peer) = start_profile(&pool, "isolated-catalogue").await;
        assert!(exchange(&mut peer, "hello", "welcome").await);
        let fd = vector("full_fd");
        peer.write_all(&fd).await.unwrap();
        let body = &fd[14..fd.len() - 5];
        receipt(&mut peer, body, 0).await;
        let worker = fleetiq_postgres::PostgresRecordCustody::new(pool.clone());
        assert!(worker.publish_bench_once().await.unwrap());
        let anchor = &suite!("event.json")["cases"][0];
        exchange_bytes(
            &mut peer,
            &hex(&anchor["packet_hex"]),
            &hex(&anchor["receipt_hex"]),
        )
        .await;
        assert!(!worker.publish_bench_once().await.unwrap());
        assert!(exchange(&mut peer, "ping", "pong").await);
        stop(child).await;
        counts(&pool, (2, 2, 0)).await;
        let rows: Vec<(i32, i64, Vec<u8>, i64)> = sqlx::query_as(include_str!("anchored.sql"))
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(
            rows,
            [
                (0, 1_699_999_986_000, body.to_vec(), 0),
                (1, 1_700_000_056_000, body.to_vec(), 0)
            ]
        );
    })
    .await
    .unwrap();
}
