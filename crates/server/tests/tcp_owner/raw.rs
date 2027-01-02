use super::*;
use fleetiq_protocol_sdk::record_wire::RecordPins;
use sha2::{Digest, Sha256};

#[path = "../../../protocol-wasm/tests/guest/core_module.rs"]
mod core_module;

fn component() -> &'static [u8] {
    static COMPONENT: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    COMPONENT.get_or_init(|| {
        let module = core_module::build("fleetiq-tcp");
        let output = module.with_extension(format!("{}.component.wasm", std::process::id()));
        let status = std::process::Command::new(env!("CARGO"))
            .args([
                "run",
                "--locked",
                "-p",
                "fleetiq-protocol-wasm",
                "--example",
                "componentize",
                "--",
            ])
            .arg(module)
            .arg(&output)
            .status()
            .unwrap();
        assert!(status.success());
        let bytes = std::fs::read(&output).unwrap();
        std::fs::remove_file(output).unwrap();
        bytes
    })
}

async fn provision(pool: &PgPool) -> RecordPins {
    let artifact = component();
    let pin = RecordPins::reviewed("test.record".into(), "1".into(), artifact);
    sqlx::raw_sql(include_str!("setup.sql"))
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(include_str!("component.sql"))
        .bind(artifact)
        .execute(pool)
        .await
        .unwrap();
    fixture::grant(pool, pin.clone()).await;
    pin
}

async fn connect(pool: &PgPool) -> (Child, TcpStream) {
    let (child, mut peer) = start_profile(pool, "isolated-raw").await;
    peer.write_all(&vector("hello")).await.unwrap();
    reply(&mut peer, "welcome").await;
    (child, peer)
}

fn wrong_slot() -> Vec<u8> {
    let suite: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/acquisition.json"
    )).unwrap();
    hex(&suite["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "wrong_slot")
        .unwrap()["hex"])
}

fn delivery(name: &str) -> Vec<u8> {
    let suite: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/delivery.json"
    ))
    .unwrap();
    hex(&suite["packets"][name]["hex"])
}

fn hex(value: &serde_json::Value) -> Vec<u8> {
    value
        .as_str()
        .unwrap()
        .split_whitespace()
        .map(|pair| u8::from_str_radix(pair, 16).unwrap())
        .collect()
}

async fn receipt(peer: &mut TcpStream, body: &[u8], outcome: u8) {
    let mut bytes = [0; 45];
    peer.read_exact(&mut bytes).await.unwrap();
    assert_eq!(&bytes[..14], &vector("two_buses_receipt")[..14]);
    assert_eq!(bytes[14], body[0]);
    assert_eq!(&bytes[15..23], &body[4..12]);
    assert_eq!(bytes[23], outcome);
    let digest = Sha256::new()
        .chain_update([0xf1, 2, if body[0] == 0 { 0x11 } else { 0x10 }])
        .chain_update(body)
        .finalize();
    assert_eq!(&bytes[24..40], &digest[..16]);
}

async fn counts(pool: &PgPool, expected: (i64, i64, i64)) {
    let actual: (i64, i64, i64) = sqlx::query_as(include_str!("counts.sql"))
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(actual, expected);
}

async fn waiting(pool: &PgPool, table: &str) {
    while !sqlx::query_scalar::<_, bool>(include_str!("waiting.sql"))
        .bind(table)
        .fetch_one(pool)
        .await
        .unwrap()
    {
        tokio::task::yield_now().await;
    }
}

async fn lose_reply(pool: &PgPool) {
    let (mut child, mut peer) = connect(pool).await;
    let mut work = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE ingestion.tcp_pending_interpretations IN SHARE MODE")
        .execute(&mut *work)
        .await
        .unwrap();
    peer.write_all(&vector("two_buses")).await.unwrap();
    waiting(pool, "ingestion.tcp_pending_interpretations").await;
    counts(pool, (0, 0, 0)).await;
    // The writer holds the session lock until commit. Queue an exclusive
    // lock behind it and ahead of the subsequent receipt guard.
    let mut gate = pool.begin().await.unwrap();
    let lock = async {
        sqlx::query("LOCK TABLE ingestion.tcp_session_owners IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *gate)
            .await
            .unwrap();
    };
    let release = async {
        waiting(pool, "ingestion.tcp_session_owners").await;
        work.commit().await.unwrap();
    };
    tokio::join!(lock, release);
    counts(pool, (1, 1, 0)).await;
    assert_eq!(
        peer.try_read(&mut [0]).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    drop(peer);
    child.kill().await.unwrap();
    gate.rollback().await.unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn committed_before_write_restart_and_repack(pool: PgPool) {
    let pin = provision(&pool).await;
    timeout(Duration::from_secs(45), async {
        lose_reply(&pool).await;
        let row: (i64, Vec<u8>, Vec<u8>, i64, sqlx::types::Json<RecordPins>) =
            sqlx::query_as(include_str!("evidence.sql"))
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(row.1, &vector("two_buses")[14..94]);
        assert_eq!(row.2, &vector("two_buses_receipt")[24..40]);
        assert_eq!(row.3, 1);
        assert_eq!(row.4.0, pin);
        let (child, mut peer) = connect(&pool).await;
        peer.write_all(&vector("two_buses")).await.unwrap();
        reply(&mut peer, "two_buses_receipt").await;
        counts(&pool, (1, 1, 0)).await;
        peer.write_all(&vector("repacked_retry")).await.unwrap();
        receipt(&mut peer, &vector("full_fd")[14..132], 0).await;
        reply(&mut peer, "two_buses_receipt").await;
        counts(&pool, (2, 2, 0)).await;
        assert_eq!(
            row,
            sqlx::query_as(include_str!("evidence.sql"))
                .fetch_one(&pool)
                .await
                .unwrap()
        );
        stop(child).await;
    })
    .await
    .unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn fatal_packet_then_independent_commit_and_retry(pool: PgPool) {
    provision(&pool).await;
    timeout(Duration::from_secs(60), async {
        for packet in [
            delivery("bad_boot"),
            delivery("short_identity"),
            delivery("duplicate_identity"),
            vector("wrong_crc"),
            vector("event"),
        ] {
            let (child, mut peer) = connect(&pool).await;
            peer.write_all(&packet).await.unwrap();
            closed(&mut peer).await;
            stop(child).await;
        }
        counts(&pool, (0, 0, 0)).await;
        let (child, mut peer) = connect(&pool).await;
        sqlx::raw_sql(include_str!("reject.sql"))
            .execute(&pool)
            .await
            .unwrap();
        let packet = delivery("mixed_three");
        peer.write_all(&packet).await.unwrap();
        receipt(&mut peer, &packet[14..64], 0).await;
        receipt(&mut peer, &packet[80..130], 0).await;
        counts(&pool, (2, 2, 0)).await;
        // Simulate losing the last proof at the device.
        stop(child).await;
        let (child, mut peer) = connect(&pool).await;
        sqlx::query("ALTER TABLE ingestion.tcp_quarantine_alerts DROP CONSTRAINT test_failure")
            .execute(&pool)
            .await
            .unwrap();
        peer.write_all(&delivery("identity_only")).await.unwrap();
        receipt(&mut peer, &packet[66..78], 1).await;
        peer.write_all(&delivery("t802")).await.unwrap();
        receipt(&mut peer, &packet[80..130], 0).await;
        peer.write_all(&packet).await.unwrap();
        receipt(&mut peer, &packet[14..64], 0).await;
        receipt(&mut peer, &packet[66..78], 1).await;
        receipt(&mut peer, &packet[80..130], 0).await;
        counts(&pool, (3, 2, 1)).await;
        peer.write_all(&vector("unknown_required")).await.unwrap();
        reply(&mut peer, "quarantine_receipt").await;
        for invalid in [vector("fd_length_nine"), wrong_slot()] {
            peer.write_all(&invalid).await.unwrap();
            receipt(&mut peer, &invalid[14..invalid.len() - 5], 1).await;
        }
        counts(&pool, (6, 2, 4)).await;
        stop(child).await;
    })
    .await
    .unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn exact_proof_survives_unavailable_reader_and_changed_semantics(pool: PgPool) {
    use fleetiq_domain::{AssetId, TenantId, UnixTimeMillis};
    use fleetiq_ingestion::tcp_custody::{Proposal, RecordCopy, RecordCustody};
    use fleetiq_postgres::PostgresRecordCustody;

    // Model a prior release that accepted an acquisition reference before slot validation.
    // The newly selected fixture cannot execute as a component.
    seed(&pool).await;
    let tenant = TenantId::new("tenant-a").unwrap();
    let device = AssetId::new("device-a").unwrap();
    let packet = wrong_slot();
    let body = &packet[14..packet.len() - 5];
    let copy = RecordCopy::new(&tenant, &device, body).unwrap();
    let mut pin = fixture::pin();
    pin.reader = RecordPins::reviewed("prior".into(), "1".into(), b"old");
    PostgresRecordCustody::new(pool.clone())
        .accept(
            copy,
            &Proposal {
                pin,
                received_at: UnixTimeMillis::new(1),
                period: Some(0),
            },
        )
        .await
        .unwrap();
    timeout(Duration::from_secs(30), async {
        let (child, mut peer) = connect(&pool).await;
        peer.write_all(&packet).await.unwrap();
        let suite: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/compatibility.json"
        )).unwrap();
        let mut actual = [0;45];
        peer.read_exact(&mut actual).await.unwrap();
        assert_eq!(actual.as_slice(),hex(&suite["new"]["old_receipt"]["hex"]));
        peer.write_all(&vector("two_buses")).await.unwrap();
        peer.write_all(&vector("ping")).await.unwrap();
        reply(&mut peer, "pong").await;
        counts(&pool, (1, 1, 0)).await;
        stop(child).await;
    })
    .await
    .unwrap();
}

#[path = "events.rs"]
mod events;

#[path = "catalogue.rs"]
mod catalogue;

#[path = "snapshots.rs"]
mod snapshots;
