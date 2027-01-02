use super::*;
use tokio::io::AsyncWriteExt;
struct TestOwner;
impl Owner for TestOwner {
    fn generation(&self) -> NonZeroU64 {
        NonZeroU64::MIN
    }
    fn reset(&self, _: Declaration) -> impl Future<Output = Option<Decision>> + Send {
        std::future::ready(None)
    }
    async fn write(
        &self,
        socket: &TcpStream,
        _: Option<(Declaration, Decision)>,
        bytes: &[u8],
        _: Instant,
    ) -> Option<()> {
        socket.writable().await.ok()?;
        (socket.try_write(bytes).ok()? == bytes.len()).then_some(())
    }
    async fn release(&self) {}
}
async fn deny(_: Vec<u8>) -> Option<TestOwner> {
    None
}
async fn unexpected(_: Vec<u8>) -> Option<TestOwner> {
    panic!()
}

use tokio::sync::oneshot;

#[path = "../../tests/tcp_owner/wire.rs"]
mod wire;
use wire::{closed, reply, vector};

#[tokio::test]
async fn fragmented_hello_idle_probe_and_shutdown() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, shutdown) = oneshot::channel();
    let task = tokio::spawn(listen(
        Profile::Control,
        listener,
        |id| async move { (id == b"CR1-000017").then_some(TestOwner) },
        shutdown,
    ));
    let mut peer = TcpStream::connect(address).await.unwrap();
    let hello = vector("hello");
    peer.write_all(&hello[..1]).await.unwrap();
    peer.write_all(&hello[1..]).await.unwrap();
    reply(&mut peer, "welcome").await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(120)).await;
    tokio::time::resume();
    peer.write_all(&vector("ping")).await.unwrap();
    reply(&mut peer, "pong").await;
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
    closed(&mut peer).await;
}

async fn pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    (peer, listener.accept().await.unwrap().0)
}

#[tokio::test]
async fn denied_registration_is_refused_then_closed() {
    let (mut peer, socket) = pair().await;
    peer.write_all(&vector("hello")).await.unwrap();
    connection(
        Profile::Control,
        socket,
        NonZeroU64::MIN,
        std::future::pending::<()>(),
        &deny,
    )
    .await;
    reply(&mut peer, "refused").await;
    closed(&mut peer).await;
}

#[tokio::test]
async fn illegal_phase_version_switch_and_records_never_get_success() {
    for name in ["ping", "hello", "two_buses", "welcome"] {
        let (mut peer, socket) = pair().await;
        let server = async {
            connection(
                Profile::Control,
                socket,
                NonZeroU64::MIN,
                std::future::pending::<()>(),
                &|_| async { Some(TestOwner) },
            )
            .await;
        };
        let client = async {
            if name != "welcome" {
                peer.write_all(&vector("hello")).await.unwrap();
                reply(&mut peer, "welcome").await;
            }
            let mut bytes = vector(name);
            if name == "ping" {
                bytes[9] = 3;
            }
            peer.write_all(&bytes).await.unwrap();
            peer.shutdown().await.unwrap();
            closed(&mut peer).await;
        };
        tokio::join!(server, client);
    }
}

#[tokio::test]
async fn partial_eof_does_not_authorize() {
    let (mut peer, socket) = pair().await;
    peer.write_all(&vector("hello")[..4]).await.unwrap();
    peer.shutdown().await.unwrap();
    connection(
        Profile::Control,
        socket,
        NonZeroU64::MIN,
        std::future::pending::<()>(),
        &unexpected,
    )
    .await;
    closed(&mut peer).await;
}

#[test]
fn explicit_synthetic_profile_and_loopback_are_required() {
    assert!(Config::read(|_| None).is_err());
    let config = |profile: &str, bind: &str| {
        Config::read(|key| {
            Some(
                match key {
                    "FLEETIQ_BENCH_PROFILE" => profile,
                    "FLEETIQ_BENCH_BIND" => bind,
                    "FLEETIQ_BENCH_REVISION" => "1",
                    _ => "synthetic",
                }
                .to_owned(),
            )
        })
    };
    assert!(config("isolated-test", "127.0.0.1:55028").is_ok());
    assert!(config("isolated-records", "[::1]:55028").is_ok());
    assert!(config("isolated-records", "0.0.0.0:55028").is_err());
    assert!(config("isolated-raw", "[::1]:55028").is_ok());
    assert!(config("isolated-raw", "0.0.0.0:55028").is_err());
    assert!(config("live", "127.0.0.1:55028").is_err());
    assert!(config("isolated-test", "0.0.0.0:55028").is_err());
    assert!(config("isolated-test", "[::1]:0").is_err());
}

#[tokio::test]
async fn fragments_cannot_move_the_first_byte_deadline() {
    let (mut peer, socket) = pair().await;
    let hello = vector("hello");
    peer.write_all(&hello[..1]).await.unwrap();
    socket.readable().await.unwrap();
    tokio::time::pause();
    let server = connection(
        Profile::Control,
        socket,
        NonZeroU64::MIN,
        std::future::pending::<()>(),
        &unexpected,
    );
    tokio::pin!(server);
    // Poll the ready first byte before advancing the monotonic clock.
    tokio::select! {
        biased;
        () = &mut server => panic!(),
        () = std::future::ready(()) => {}
    }
    tokio::time::advance(Duration::from_secs(29)).await;
    peer.write_all(&hello[1..3]).await.unwrap();
    tokio::select! {
        biased;
        () = &mut server => panic!(),
        () = std::future::ready(()) => {}
    }
    tokio::time::advance(Duration::from_secs(1)).await;
    tokio::select! {
        biased;
        () = &mut server => {}
        () = tokio::time::sleep(Duration::from_millis(2)) => panic!("assembly window moved"),
    }
    closed(&mut peer).await;
}
