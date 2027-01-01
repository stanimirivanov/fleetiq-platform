//! Two independent Linux listeners with separate pools and the same registration.
#![cfg(test)]
#![cfg(target_os = "linux")]
use fleetiq_protocol_sdk::record_wire::RecordPins;
use sqlx::{ConnectOptions, PgPool};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    time::timeout,
};

async fn start(pool: &PgPool) -> (Child, TcpStream) {
    let reservation = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = reservation.local_addr().unwrap();
    drop(reservation);
    let mut child = Command::new(env!("CARGO_BIN_EXE_fleetiq-server"))
        .arg("bench-tcp")
        .env_clear()
        .env(
            "DATABASE_URL",
            pool.connect_options().to_url_lossy().as_str(),
        )
        .env("FLEETIQ_BENCH_BIND", address.to_string())
        .env("FLEETIQ_BENCH_PROFILE", "isolated-test")
        .env("FLEETIQ_BENCH_TENANT", "tenant-a")
        .env("FLEETIQ_BENCH_DEVICE", "device-a")
        .env("FLEETIQ_BENCH_CHANNEL", "bench")
        .env("FLEETIQ_BENCH_REVISION", "1")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    loop {
        assert!(child.try_wait().unwrap().is_none());
        if let Ok(peer) = TcpStream::connect(address).await {
            return (child, peer);
        }
        tokio::task::yield_now().await;
    }
}

async fn stop(mut child: Child) {
    assert!(
        Command::new("kill")
            .args(["-TERM", &child.id().unwrap().to_string()])
            .status()
            .await
            .unwrap()
            .success()
    );
    assert!(
        timeout(Duration::from_secs(8), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

async fn seed(pool: &PgPool) {
    sqlx::raw_sql(include_str!("tcp_owner/setup.sql"))
        .execute(pool)
        .await
        .unwrap();
    let pin = RecordPins::reviewed("test.record".into(), "1".into(), b"fixture");
    sqlx::query(include_str!(
        "../../postgres/src/ingestion/protocol_routing/record/admit.sql"
    ))
    .bind("tenant-a")
    .bind(pin.package_id)
    .bind(pin.package_version)
    .bind(pin.digest.as_slice())
    .bind(pin.world)
    .bind(1_i32)
    .bind(pin.execution.as_slice())
    .bind("operator-a")
    .bind(1_i64)
    .execute(pool)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!("tcp_owner/grant.sql"))
        .execute(pool)
        .await
        .unwrap();
}

#[path = "tcp_owner/wire.rs"]
mod wire;
use wire::{closed, reply, vector};

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn newest_listener_alone_can_reply_and_retire(pool: PgPool) {
    seed(&pool).await;
    timeout(Duration::from_secs(35), async {
        let ((first, mut a), (second, mut b)) = tokio::join!(start(&pool), start(&pool));
        let hello = vector("hello");
        let ping = vector("ping");
        a.write_all(&hello).await.unwrap();
        reply(&mut a, "welcome").await;
        b.write_all(&hello).await.unwrap();
        reply(&mut b, "welcome").await;
        a.write_all(&ping).await.unwrap();
        closed(&mut a).await;
        stop(first).await;
        b.write_all(&ping).await.unwrap();
        reply(&mut b, "pong").await;
        stop(second).await;
        closed(&mut b).await;
        let active: bool = sqlx::query_scalar("SELECT active FROM ingestion.tcp_session_owners")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(!active);
    })
    .await
    .unwrap();
}

async fn exchange(peer: &mut TcpStream, request: &str, response: &str) -> bool {
    peer.write_all(&vector(request)).await.unwrap();
    let expected = vector(response);
    let mut actual = vec![0; expected.len()];
    if peer.read(&mut actual[..1]).await.unwrap() == 0 {
        return false;
    }
    peer.read_exact(&mut actual[1..]).await.unwrap();
    assert_eq!(actual, expected);
    true
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn concurrent_authorizations_and_revocation(pool: PgPool) {
    seed(&pool).await;
    timeout(Duration::from_secs(35), async {
        let ((first, mut a), (second, mut b)) = tokio::join!(start(&pool), start(&pool));
        let (left, right) = tokio::join!(
            exchange(&mut a, "hello", "welcome"),
            exchange(&mut b, "hello", "welcome")
        );
        // Either WELCOME can precede the other claim. After both decisions
        // exactly one connection can still answer.
        let (x, y) = tokio::join!(
            async { left && exchange(&mut a, "ping", "pong").await },
            async { right && exchange(&mut b, "ping", "pong").await }
        );
        assert_ne!(x, y);
        let current = if x { &mut a } else { &mut b };
        sqlx::query!("UPDATE metadata.tenants SET is_active = FALSE WHERE tenant_id = 'tenant-a'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(!exchange(current, "ping", "pong").await);
        tokio::join!(stop(first), stop(second));
    })
    .await
    .unwrap();
}
