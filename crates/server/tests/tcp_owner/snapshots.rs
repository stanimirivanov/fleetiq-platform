use super::*;
use fleetiq_protocol_host::record::{Phase, Preflight, preflight};
use serde_json::Value;

macro_rules! vectors {
    ($file:literal) => {
        serde_json::from_str::<Value>(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/",
            $file
        )))
        .unwrap()
    };
}

fn case(suite: &Value, name: &str) -> Vec<u8> {
    hex(&suite["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap()["hex"])
}

#[test]
fn short_status_is_a_discardable_body() {
    let packet = case(&vectors!("snapshot.json"), "short_fixed");
    assert!(matches!(
        preflight(&packet, Phase::Authorized),
        Preflight::Ready(_)
    ));
}

#[test]
fn validate_complete_candidates_before_ordering() {
    for suite in [
        vectors!("snapshot.json"),
        vectors!("acquisition-limits.json"),
        vectors!("backpressure.json"),
    ] {
        for c in suite["cases"].as_array().unwrap() {
            if !matches!(c["type"].as_str(), Some("0x12" | "0x13")) {
                continue;
            }
            let name = c["name"].as_str().unwrap();
            let packet = hex(&c["hex"]);
            let checked = preflight(&packet, Phase::Authorized);
            if c["expected"] == "close_without_receipt" {
                assert!(matches!(checked, Preflight::Close), "{name}");
                continue;
            }
            let Preflight::Ready(checked) = checked else {
                panic!("{name}")
            };
            let candidate =
                checked.snapshot(&fleetiq_protocol_host::record::expected_packet(&packet).unwrap());
            let valid = candidate.is_some_and(|s| s.coherent(&[]));
            let conflict = matches!(name, "revision_conflict" | "same_revision_changed");
            assert_eq!(
                valid,
                conflict || c["expected"] != "discard_snapshot",
                "{name}"
            );
        }
    }
}

async fn open(pool: &PgPool) -> (Child, TcpStream) {
    let (child, mut peer) = start_profile(pool, "isolated-records").await;
    assert!(exchange(&mut peer, "hello", "welcome").await);
    (child, peer)
}

async fn send(peer: &mut TcpStream, names: &[&str]) {
    let suite = vectors!("snapshot.json");
    for name in names {
        peer.write_all(&case(&suite, name)).await.unwrap();
    }
    // The next response must be a PONG, even after malformed candidates.
    assert!(exchange(peer, "ping", "pong").await);
}

async fn live(pool: &PgPool) -> Vec<(i16, i64, Value)> {
    sqlx::query_as(
        "SELECT kind, revision, facts FROM ingestion.tcp_current_snapshots ORDER BY kind",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn snapshots_are_ordered_per_socket_and_type(pool: PgPool) {
    provision(&pool).await;
    timeout(Duration::from_secs(90), async {
        let (first, mut a) = open(&pool).await;
        send(
            &mut a,
            &[
                "short_fixed",
                "two_bus_status",
                "same_duplicate",
                "revision_conflict",
            ],
        )
        .await;
        let status = live(&pool).await;
        assert_eq!(status.len(), 1);
        assert_eq!(status[0].2["health"], 2);
        assert_eq!(status[0].2["events"]["next"], 24051);
        assert_eq!(status[0].2["inventory"]["complete"], true);
        send(&mut a, &["partial", "bad_fill"]).await;
        let partial = live(&pool).await;
        assert_eq!(partial[0].1, 2);
        assert!(partial[0].2.get("events").is_none());
        assert_eq!(partial[0].2["inventory"]["complete"], false);
        send(
            &mut a,
            &[
                "advanced_status",
                "independent_types",
                "older_revision",
                "new_connection",
            ],
        )
        .await;
        let both = live(&pool).await;
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].2["capabilities"], 61);
        assert_eq!(both[0].2["can"]["1"]["reference"], 23);
        assert_eq!(both[1].1, 12);
        assert!(both[1].2["age_s"].is_null());
        let (second, mut b) = open(&pool).await;
        assert_eq!(live(&pool).await, []);
        send(
            &mut b,
            &["stale_across_types", "new_connection", "stale_across_types"],
        )
        .await;
        let fresh = live(&pool).await;
        assert_eq!(fresh.len(), 1);
        assert_eq!((fresh[0].0, fresh[0].1), (19, 1));
        a.write_all(&case(&vectors!("snapshot.json"), "new_boot"))
            .await
            .unwrap();
        a.write_all(&vector("ping")).await.unwrap();
        closed(&mut a).await;
        assert_eq!(live(&pool).await, fresh);
        stop(first).await;
        stop(second).await;
        assert_eq!(live(&pool).await, []);
        let (third, mut c) = open(&pool).await;
        send(&mut c, &["new_boot", "stale_boot"]).await;
        assert_eq!(live(&pool).await[0].2["uptime_ms"], 5);
        stop(third).await;
        counts(&pool, (0, 0, 0)).await;
        let retained: i64 = sqlx::query_scalar("SELECT count(*) FROM ingestion.tcp_snapshots")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(retained, 6);
    })
    .await
    .unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn diagnostics_are_independent_of_status(pool: PgPool) {
    provision(&pool).await;
    timeout(Duration::from_secs(60), async {
        let (child, mut peer) = start_profile(&pool, "isolated-catalogue").await;
        assert!(exchange(&mut peer, "hello", "welcome").await);
        let suite = vectors!("diagnostic.json");
        for name in ["wrong_width", "bad_percent", "bad_enum", "age_sentinel"] {
            let packet = hex(&suite["packets"][name]["hex"]);
            peer.write_all(&packet).await.unwrap();
            receipt(&mut peer, &packet[14..packet.len() - 5], 0).await;
        }
        stop(child).await;
        counts(&pool, (4, 4, 0)).await;
        let evidence: Vec<Value> =
            sqlx::query_scalar("SELECT entries FROM ingestion.tcp_diagnostics ORDER BY copy_id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(evidence.len(), 4);
        for entries in &evidence {
            assert_eq!(entries[0]["quality"], "unusable");
            assert!(entries[0]["value"].is_null());
        }
        assert_eq!(evidence[0][0]["raw"], serde_json::json!([187]));
        assert_eq!(evidence[0][1]["value"], "24000");
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ingestion.tcp_snapshots")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
    })
    .await
    .unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn reset_hold_masks_only_affected_bounds(pool: PgPool) {
    provision(&pool).await;
    timeout(Duration::from_secs(60), async {
        let (child, mut peer) = open(&pool).await;
        let alarm = vectors!("alarm.json");
        peer.write_all(&hex(&alarm["packets"]["both_active"]["hex"]))
            .await
            .unwrap();
        assert!(exchange(&mut peer, "ping", "pong").await);
        assert_eq!(
            live(&pool).await[0].2["inventory"]["active"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        sqlx::query(include_str!("hold.sql"))
            .execute(&pool)
            .await
            .unwrap();
        assert!(live(&pool).await[0].2.get("events").is_none());
        stop(child).await;
        let (child, mut peer) = open(&pool).await;
        peer.write_all(&hex(&alarm["packets"]["after_reset"]["hex"]))
            .await
            .unwrap();
        assert!(exchange(&mut peer, "ping", "pong").await);
        let status = live(&pool).await;
        assert!(status[0].2.get("events").is_none());
        assert_eq!(status[0].2["inventory"]["complete"], true);
        stop(child).await;
    })
    .await
    .unwrap();
}

async fn apply(owner: &fleetiq_postgres::PostgresTcpOwner, suite: &Value, name: &str) -> bool {
    let packet = case(suite, name);
    let Preflight::Ready(checked) = preflight(&packet, Phase::Authorized) else {
        panic!("{name}")
    };
    let candidate = checked
        .snapshot(&fleetiq_protocol_host::record::expected_packet(&packet).unwrap())
        .unwrap();
    owner.snapshot(&candidate).await.unwrap()
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn omitted_queue_pressure_and_limits_are_unknown(pool: PgPool) {
    seed(&pool).await;
    let first = fixture::claim(&pool).await;
    let pressure = vectors!("backpressure.json");
    assert!(apply(&first, &pressure, "blocked").await);
    let blocked = live(&pool).await;
    assert_eq!(blocked[0].2["pressure"]["255"]["active"], 14);
    assert_eq!(blocked[0].2["telemetry"]["oldest"], 100);
    assert_eq!(blocked[0].2["sampler"]["0"]["used"], 64);
    assert!(apply(&first, &pressure, "partial").await);
    assert!(!apply(&first, &pressure, "stale_block").await);
    let partial = live(&pool).await;
    assert!(partial[0].2.get("telemetry").is_none());
    assert!(partial[0].2.get("sampler").is_none());
    assert!(partial[0].2["pressure"].get("255").is_none());
    assert_eq!(partial[0].2["pressure"]["0"]["known"], 4);
    let second = fixture::claim(&pool).await;
    let limits = vectors!("acquisition-limits.json");
    assert!(apply(&second, &limits, "strict").await);
    assert_eq!(
        live(&pool).await[0].2["limits"]["0"]["2"]
            .as_array()
            .unwrap()
            .len(),
        26
    );
    assert!(apply(&second, &limits, "revision_two").await);
    assert!(!apply(&second, &limits, "same_revision_changed").await);
    assert!(apply(&second, &limits, "details_withdrawn").await);
    assert!(live(&pool).await[0].2.get("limits").is_none());
    second.release().await.unwrap();
    assert_eq!(live(&pool).await, []);
}
