//! Exercise the public subscriber with a scripted loopback MQTT 5 peer.
#![allow(clippy::unwrap_used, reason = "fixture failures abort the test")]

use fleetiq_mqtt::{Config, Failure, Handler, Observation, run};
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    sync::{Arc, OnceLock},
    time::{Duration, SystemTime},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::Notify,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        RootCertStore, ServerConfig, pki_types::PrivatePkcs8KeyDer, server::WebPkiClientVerifier,
    },
};

const TOPIC: &str = "fiq/v1/t/a/c/b/d/c/g/d/up";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Accepted,
    Cancel,
    Revoke,
    Reject,
    WrongGrant,
    Foreign,
    ResumeMissing,
    InterruptedSubscribe,
}

struct Host<'a>(&'a Notify, &'a Notify, Scenario, &'a OnceLock<SystemTime>);

impl Handler for Host<'_> {
    type Confirmation = ();
    async fn accept(
        &self,
        topic: &str,
        payload: &[u8],
        received: SystemTime,
    ) -> Result<(), Failure> {
        assert_eq!(topic, TOPIC);
        assert_eq!(payload, [7; 23]);
        if self.2 == Scenario::Accepted {
            assert!(
                received < *self.3.get().unwrap(),
                "PUBLISH must be timed before SUBACK"
            );
        }
        self.0.notified().await;
        if self.2 == Scenario::Reject {
            return Err(Failure::Rejected);
        }
        Ok(())
    }
    async fn receipt(&self, (): ()) -> Result<[u8; 50], Failure> {
        self.1.notified().await;
        if self.2 == Scenario::Revoke {
            return Err(Failure::Rejected);
        }
        Ok([9; 50])
    }
}

async fn packet(stream: &mut (impl tokio::io::AsyncRead + Unpin)) -> (u8, Vec<u8>) {
    let kind = stream.read_u8().await.unwrap();
    let mut body = vec![0; usize::from(stream.read_u8().await.unwrap())];
    stream.read_exact(&mut body).await.unwrap();
    (kind, body)
}

async fn fixture() -> (TcpListener, TlsAcceptor, Config) {
    let tls = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(tls.cert.der().clone()).unwrap();
    let verifier = WebPkiClientVerifier::builder(Arc::new(roots))
        .build()
        .unwrap();
    let server = ServerConfig::builder()
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![tls.cert.der().clone()],
            PrivatePkcs8KeyDer::from(tls.signing_key.serialize_der()).into(),
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dir = std::env::temp_dir().join(format!("mqtt-session-{}", getrandom::u64().unwrap()));
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let config = Config {
        host: "127.0.0.1".into(),
        port: listener.local_addr().unwrap().port(),
        client_id: "adapter".into(),
        uplink: TOPIC.into(),
        ca: tls.cert.pem().into_bytes(),
        certificate: tls.cert.pem().into_bytes(),
        private_key: tls.signing_key.serialize_pem().into_bytes(),
        session_dir: dir,
    };
    (listener, TlsAcceptor::from(Arc::new(server)), config)
}

async fn closed(wire: &mut (impl tokio::io::AsyncRead + Unpin)) -> bool {
    match wire.read_u8().await {
        Ok(_) => false,
        Err(e) => matches!(
            e.kind(),
            std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset
        ),
    }
}

async fn subscription(wire: &mut (impl tokio::io::AsyncRead + Unpin)) -> [u8; 2] {
    let (kind, sub) = packet(wire).await;
    assert_eq!(kind, 0x82);
    let (id, body) = sub.split_first_chunk::<2>().unwrap();
    let mut expected = vec![0, 0, u8::try_from(TOPIC.len()).unwrap()];
    expected.extend(TOPIC.as_bytes());
    expected.push(1);
    assert_eq!(body, expected);
    *id
}

async fn peer(
    listener: TcpListener,
    server: TlsAcceptor,
    scenario: Scenario,
    committed: &Notify,
    authorized: &Notify,
    stop: &Notify,
    grant: &OnceLock<SystemTime>,
) -> bool {
    let mut wire = server
        .accept(listener.accept().await.unwrap().0)
        .await
        .unwrap();
    let (kind, connect) = packet(&mut wire).await;
    assert_eq!(kind, 0x10);
    assert_eq!(connect.get(7), Some(&0));
    for property in [
        &[0x11, 0, 0, 14, 16][..],
        &[0x21, 0, 1],
        &[0x27, 0, 0, 4, 0],
    ] {
        assert!(connect.windows(property.len()).any(|w| w == property));
    }
    if scenario == Scenario::ResumeMissing {
        wire.write_all(&[0x20, 3, 1, 0, 0]).await.unwrap();
        return closed(&mut wire).await;
    }
    wire.write_all(&[0x20, 3, 0, 0, 0]).await.unwrap();
    if scenario == Scenario::InterruptedSubscribe {
        subscription(&mut wire).await;
        drop(wire);
        wire = server
            .accept(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        assert_eq!(packet(&mut wire).await.0, 0x10);
        wire.write_all(&[0x20, 3, 1, 0, 0]).await.unwrap();
    }
    let [hi, lo] = subscription(&mut wire).await;
    if scenario == Scenario::WrongGrant {
        wire.write_all(&[0x90, 4, hi, lo, 0, 0]).await.unwrap();
        return closed(&mut wire).await;
    }
    let suback = [0x90, 4, hi, lo, 0, 1];
    if scenario != Scenario::Accepted {
        wire.write_all(&suback).await.unwrap();
    }
    let len = u8::try_from(TOPIC.len()).unwrap();
    let mut publish = vec![0x32, len + 28, 0, len];
    publish.extend(if scenario == Scenario::Foreign {
        b"fiq/v1/t/x/c/b/d/c/g/d/up"
    } else {
        TOPIC.as_bytes()
    });
    publish.extend([0, 5, 0]);
    publish.extend([7; 23]);
    wire.write_all(&publish).await.unwrap();
    if scenario == Scenario::Foreign {
        return closed(&mut wire).await;
    }
    if matches!(scenario, Scenario::Cancel | Scenario::Accepted) {
        assert_eq!(packet(&mut wire).await, (0xc0, vec![]));
        wire.write_all(&[0xd0, 0]).await.unwrap();
    }
    if scenario == Scenario::Accepted {
        // A keepalive round trip separates queued delivery from the grant.
        grant.set(SystemTime::now()).unwrap();
        wire.write_all(&suback).await.unwrap();
    }
    if scenario == Scenario::Cancel {
        stop.notify_one();
        committed.notify_one();
        return closed(&mut wire).await;
    }
    committed.notify_one();
    if scenario == Scenario::Reject {
        return closed(&mut wire).await;
    }
    assert_eq!(packet(&mut wire).await, (0x40, vec![0, 5]));
    authorized.notify_one();
    if scenario == Scenario::Revoke {
        return closed(&mut wire).await;
    }
    let (kind, body) = packet(&mut wire).await;
    assert_eq!(kind, 0x32);
    assert!(
        body.get(2..)
            .unwrap()
            .starts_with(b"fiq/v1/t/a/c/b/d/c/g/d/receipt")
    );
    assert!(body.ends_with(&[9; 50]));
    stop.notify_one();
    true
}

async fn exercise(scenario: Scenario) {
    let (listener, server, config) = fixture().await;
    let dir = config.session_dir.clone();
    let clone_config = || Config {
        host: config.host.clone(),
        port: config.port,
        client_id: config.client_id.clone(),
        uplink: config.uplink.clone(),
        ca: config.ca.clone(),
        certificate: config.certificate.clone(),
        private_key: config.private_key.clone(),
        session_dir: dir.clone(),
    };
    let committed = Notify::new();
    let authorized = Notify::new();
    let stop = Notify::new();
    let grant = OnceLock::new();
    let peer = peer(
        listener,
        server,
        scenario,
        &committed,
        &authorized,
        &stop,
        &grant,
    );
    let (result, observed) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(
            Box::pin(run(
                clone_config(),
                Host(&committed, &authorized, scenario, &grant),
                stop.notified()
            )),
            peer
        )
    })
    .await
    .unwrap();
    match scenario {
        Scenario::Accepted => {
            result.unwrap();
            // The peer never acknowledged the receipt. Restart must stop
            // before a new connection can replay this publication.
            let restarted = run(
                config,
                Host(&committed, &authorized, scenario, &grant),
                std::future::pending(),
            );
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(3), restarted)
                    .await
                    .unwrap(),
                Err(Failure::Session)
            );
        }
        Scenario::Cancel | Scenario::InterruptedSubscribe => result.unwrap(),
        Scenario::Reject | Scenario::Revoke | Scenario::Foreign => {
            assert_eq!(result, Err(Failure::Rejected));
        }
        Scenario::WrongGrant => assert_eq!(result, Err(Failure::Configuration)),
        Scenario::ResumeMissing => assert_eq!(result, Err(Failure::Session)),
    }
    assert!(observed);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn poll_until_commit_then_ack_before_authorized_receipt_and_fence_unconfirmed_restart() {
    exercise(Scenario::Accepted).await;
}

#[tokio::test]
async fn shutdown_fences_a_simultaneous_confirmation() {
    exercise(Scenario::Cancel).await;
}

#[tokio::test]
async fn revocation_after_ack_suppresses_receipt() {
    exercise(Scenario::Revoke).await;
}

#[tokio::test]
async fn rejected_commit_sends_neither_effect() {
    exercise(Scenario::Reject).await;
}

#[tokio::test]
async fn subscriber_requires_exact_grant() {
    exercise(Scenario::WrongGrant).await;
}

#[tokio::test]
async fn foreign_topic_is_never_delivered() {
    exercise(Scenario::Foreign).await;
}

#[tokio::test]
async fn resume_without_local_state_stops_for_reconciliation() {
    exercise(Scenario::ResumeMissing).await;
}

#[tokio::test]
async fn session_requires_exclusive_directory_ownership() {
    let (_listener, _server, config) = fixture().await;
    let dir = config.session_dir.clone();
    let owner = fs::File::open(&dir).unwrap();
    owner.try_lock().unwrap();
    let notify = Notify::new();
    let grant = OnceLock::new();
    let result = run(
        config,
        Host(&notify, &notify, Scenario::Accepted, &grant),
        std::future::pending(),
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), result)
            .await
            .unwrap(),
        Err(Failure::Session)
    );
    drop(owner);
    fs::remove_dir(dir).unwrap();
}

#[tokio::test]
async fn interrupted_subscribe_resumes_with_one_exact_grant() {
    exercise(Scenario::InterruptedSubscribe).await;
}

struct Observer {
    events: tokio::sync::mpsc::Sender<(u8, Observation)>,
    generation: u8,
}

impl Handler for Observer {
    type Confirmation = ();

    fn begin_connection(&mut self) -> impl Future<Output = ()> {
        self.generation += 1;
        std::future::ready(())
    }

    async fn observe(&self, event: Observation) {
        self.events.send((self.generation, event)).await.unwrap();
    }

    // Distinguish an unexpected callback from transport rejection.
    fn accept(
        &self,
        _: &str,
        _: &[u8],
        _: SystemTime,
    ) -> impl Future<Output = Result<(), Failure>> {
        std::future::ready(Err(Failure::Configuration))
    }

    fn receipt(&self, (): ()) -> impl Future<Output = Result<[u8; 50], Failure>> {
        std::future::ready(Err(Failure::Configuration))
    }
}

#[tokio::test]
async fn quiet_broker_refreshes_only_the_current_grant_and_shutdown_closes_it() {
    let (listener, server, config) = fixture().await;
    let dir = config.session_dir.clone();
    let (events, mut observations) = tokio::sync::mpsc::channel(4);
    let stop = Notify::new();
    let peer = async {
        let mut wire = server
            .accept(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        assert_eq!(packet(&mut wire).await.0, 0x10);
        wire.write_all(&[0x20, 3, 0, 0, 0]).await.unwrap();
        let [hi, lo] = subscription(&mut wire).await;
        assert_eq!(observations.recv().await, Some((1, Observation::Connected)));
        wire.write_all(&[0x90, 4, hi, lo, 0, 1]).await.unwrap();
        assert_eq!(
            observations.recv().await,
            Some((1, Observation::Subscribed))
        );
        assert_eq!(packet(&mut wire).await, (0xc0, vec![]));
        assert!(observations.is_empty());
        wire.write_all(&[0xd0, 0]).await.unwrap();
        loop {
            tokio::select! {
                observation = observations.recv() => {
                    assert_eq!(observation, Some((1, Observation::Subscribed)));
                    break;
                }
                ping = packet(&mut wire) => {
                    assert_eq!(ping, (0xc0, vec![]));
                    wire.write_all(&[0xd0, 0]).await.unwrap();
                }
            }
        }
        stop.notify_one();
        assert_eq!(
            observations.recv().await,
            Some((1, Observation::Disconnected))
        );
        assert!(closed(&mut wire).await);
    };
    tokio::time::timeout(Duration::from_secs(18), async {
        let (result, ()) = tokio::join!(
            Box::pin(run(
                config,
                Observer {
                    events,
                    generation: 0
                },
                stop.notified()
            )),
            peer
        );
        result.unwrap();
    })
    .await
    .unwrap();
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn delayed_will_after_resume_cannot_assert_device_state_or_refresh_the_grant() {
    let (listener, server, config) = fixture().await;
    let dir = config.session_dir.clone();
    let (events, mut observations) = tokio::sync::mpsc::channel(4);
    let peer = async {
        for generation in 1..=2 {
            let mut wire = server
                .accept(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            assert_eq!(packet(&mut wire).await.0, 0x10);
            wire.write_all(&[0x20, 3, generation - 1, 0, 0])
                .await
                .unwrap();
            let [hi, lo] = subscription(&mut wire).await;
            assert_eq!(
                observations.recv().await,
                Some((generation, Observation::Connected))
            );
            wire.write_all(&[0x90, 4, hi, lo, 0, 1]).await.unwrap();
            assert_eq!(
                observations.recv().await,
                Some((generation, Observation::Subscribed))
            );
            if generation == 1 {
                wire.write_all(&[0xe0, 0]).await.unwrap();
            } else {
                // MQTT forwards a Will as an ordinary PUBLISH. A delayed
                // status message has no authority, even after session resume.
                let topic = b"fiq/v1/t/a/c/b/d/c/g/d/status";
                let len = u8::try_from(topic.len()).unwrap();
                let mut will = vec![0x32, len + 28, 0, len];
                will.extend(topic);
                will.extend([0, 5, 0]);
                will.extend(b"offline:old-generation!");
                wire.write_all(&will).await.unwrap();
            }
            assert_eq!(
                observations.recv().await,
                Some((generation, Observation::Disconnected))
            );
            assert!(closed(&mut wire).await);
        }
    };
    tokio::time::timeout(Duration::from_secs(8), async {
        let observer = Observer {
            events,
            generation: 0,
        };
        let (result, ()) = tokio::join!(
            Box::pin(run(config, observer, std::future::pending())),
            peer
        );
        assert_eq!(result, Err(Failure::Rejected));
    })
    .await
    .unwrap();
    fs::remove_dir_all(dir).unwrap();
}

#[path = "transport/canrover.rs"]
mod canrover;
