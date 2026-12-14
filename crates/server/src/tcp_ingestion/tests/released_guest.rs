//! Qualification of the historical Teltonika component over real TCP and PostgreSQL.
use super::*;
use fleetiq_domain::AssetId;
use fleetiq_ingestion::{IngestionDiagnosticsRepository, ProcessingEvidence, ProtocolArtifact};
use fleetiq_postgres::PostgresIngestionDiagnostics;
use fleetiq_telemetry::{ProtocolPackageId, ProtocolPackageRef, ProtocolPackageVersion};
use std::{path::PathBuf, process::Stdio};
use tokio::{process::Command, time::timeout};

const WAIT: Duration = Duration::from_secs(30);
const HANDSHAKE: &[u8] = b"\x00\x0f123456789012345";
const ARTIFACT: &[u8] = include_bytes!(
    "../../../../protocol-wasm/tests/fixtures/released-teltonika/qualification-1.wasm"
);
const PACKET_HEX: &str =
    include_str!("../../../../../packages/teltonika/tests/fixtures/codec8.hex");

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
#[ignore = "requires candidate release worker binaries in FLEETIQ_COMPAT_WORKERS"]
async fn released_guest_replies_over_tcp_at_the_declared_boundaries(pool: PgPool) {
    let workers = PathBuf::from(
        std::env::var_os("FLEETIQ_COMPAT_WORKERS").expect("candidate release worker directory"),
    );
    let mut admission = Command::new(workers.join("fleetiq-protocol-admission"))
        .arg("identity-v1")
        .env_clear()
        .stdin(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    timeout(WAIT, async {
        admission
            .stdin
            .take()
            .unwrap()
            .write_all(ARTIFACT)
            .await
            .unwrap();
        assert_eq!(admission.wait().await.unwrap().code(), Some(0));
    })
    .await
    .expect("candidate admission worker deadline");

    let artifact = ProtocolArtifact::new(ARTIFACT.to_vec()).unwrap();
    let mut channel = channel();
    channel.selection.package = ProtocolPackageRef::new(
        ProtocolPackageId::new("vendor.teltonika").unwrap(),
        ProtocolPackageVersion::new("qualification-1").unwrap(),
    );
    seed_guest(&pool, &channel, &artifact, "imei", "123456789012345").await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, shutdown) = oneshot::channel();
    let (completed_tx, mut done) = mpsc::channel(8);
    let (rejected_tx, mut rejected) = mpsc::channel(2);
    let worker = executor::IsolatedLive::new(pool.clone(), workers.join("fleetiq-protocol-live"));
    let task = tokio::spawn(transport::listen(
        listener,
        channel.clone(),
        PostgresProtocolRoutingRepository::new(pool.clone()),
        Observed {
            inner: PostgresReplayRepository::new(pool.clone()),
            completed: completed_tx,
            rejected: Some(rejected_tx),
        },
        worker.clone(),
        async { shutdown.await.unwrap() },
    ));

    let packet = PACKET_HEX
        .trim()
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect::<Vec<_>>();
    let mut client = TcpStream::connect(address).await.unwrap();
    client.write_all(HANDSHAKE).await.unwrap();
    reply(&mut client, 1).await;
    completed(&mut done, 1).await;

    client.write_all(&packet).await.unwrap();
    let mut ack = [0; 4];
    timeout(WAIT, client.read_exact(&mut ack))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ack, [0, 0, 0, 2]);
    completed(&mut done, 2).await;
    let diagnostics = PostgresIngestionDiagnostics::new(pool.clone());
    let device = AssetId::new("device-a").unwrap();
    let snapshot = diagnostics
        .snapshot(&channel.tenant_id, &device)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.frames.len(), 2);
    assert!(
        snapshot
            .frames
            .iter()
            .all(|frame| frame.processing == ProcessingEvidence::Decoded)
    );

    reject_accepted_frames(&pool).await;
    client.write_all(&packet).await.unwrap();
    completed(&mut rejected, 3).await;
    closed(&mut client).await;

    // Processing replies are still sent if the subsequent durable write fails.
    let mut fresh = TcpStream::connect(address).await.unwrap();
    fresh.write_all(HANDSHAKE).await.unwrap();
    reply(&mut fresh, 1).await;
    completed(&mut rejected, 1).await;
    closed(&mut fresh).await;

    stop.send(()).unwrap();
    timeout(WAIT, task).await.unwrap().unwrap().unwrap();
    timeout(WAIT, worker.drain()).await.unwrap();
    let after_rejection = diagnostics
        .snapshot(&channel.tenant_id, &device)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_rejection.frames, snapshot.frames);
}
