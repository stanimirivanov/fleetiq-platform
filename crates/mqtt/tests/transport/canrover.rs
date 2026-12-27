//! Exercise the FMS wire independently of the gateway subscriber.
use super::{closed, fixture, packet};
use fleetiq_mqtt::{
    Failure,
    canrover::{Config, Delivery, Effect, Handler, Subscriber},
};
use std::{fs, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Notify,
};

const PREFIX: &str = "fms/v1/demo/dev/ABC/";
const INPUTS: [&str; 8] = [
    "status", "meta", "tlm/live", "tlm/hist", "evt", "alm", "diag", "recover",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    Accepted,
    PartialGrant,
    OverLimit,
    Foreign,
    Retained,
    WrongQos,
    Rate,
    Bytes,
    Queue,
    Interrupted,
    Denied,
    Revoked,
    LongReceipt,
}

struct Host<'a>(&'a Notify, Case);

impl Handler for Host<'_> {
    type Confirmation = ();

    async fn commit(&mut self, input: Delivery<'_>) -> Result<((), Option<Vec<u8>>), Failure> {
        if matches!(self.1, Case::Rate | Case::Bytes | Case::Queue) {
            assert_eq!(input.qos, 0);
            self.0.notify_one();
            if self.1 == Case::Queue {
                std::future::pending::<()>().await;
            }
            return Ok(((), None));
        }
        assert!(
            !matches!(
                self.1,
                Case::PartialGrant
                    | Case::OverLimit
                    | Case::Foreign
                    | Case::Retained
                    | Case::WrongQos
            ),
            "unauthorized callback"
        );
        assert_eq!(input.topic, format!("{PREFIX}evt"));
        assert_eq!(input.payload, [7; 23]);
        self.0.notified().await;
        Ok((
            (),
            Some(vec![9; if self.1 == Case::LongReceipt { 513 } else { 55 }]),
        ))
    }

    fn authorize(
        &mut self,
        (): &(),
        effect: Effect<'_>,
    ) -> impl Future<Output = Result<impl Sized + '_, Failure>> {
        if self.1 == Case::Revoked && matches!(effect, Effect::Settle(_)) {
            return std::future::ready(Err(Failure::Rejected));
        }
        std::future::ready(Ok(()))
    }
}

fn publication(header: u8, topic: &str, size: usize) -> Vec<u8> {
    let mut body = u16::try_from(topic.len()).unwrap().to_be_bytes().to_vec();
    body.extend(topic.bytes());
    if header & 2 != 0 {
        body.extend([0, 5]);
    }
    body.push(0);
    body.resize(body.len() + size, 7);
    let mut wire = vec![header];
    let mut remaining = body.len();
    while remaining >= 128 {
        wire.push(128 | u8::try_from(remaining % 128).unwrap());
        remaining /= 128;
    }
    wire.push(u8::try_from(remaining).unwrap());
    wire.extend(body);
    wire
}

async fn grant(
    wire: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin),
    case: Case,
) -> [u8; 13] {
    let (kind, connect) = packet(wire).await;
    assert_eq!(kind, 0x10);
    assert_eq!(connect.get(7), Some(&0));
    for property in [
        &[0x11, 0, 1, 81, 128][..],
        &[0x21, 0, 1],
        &[0x27, 0, 0, 64, 105],
    ] {
        assert!(connect.windows(property.len()).any(|w| w == property));
    }
    wire.write_all(&[0x20, 3, 0, 0, 0]).await.unwrap();
    assert_eq!(wire.read_u8().await.unwrap(), 0x82);
    let len = wire.read_u8().await.unwrap();
    assert!(len >= 128);
    assert_eq!(wire.read_u8().await.unwrap(), 1);
    let id = wire.read_u16().await.unwrap();
    assert_eq!(wire.read_u8().await.unwrap(), 0);
    let mut remaining = usize::from(len) - 3;
    for suffix in INPUTS {
        let topic = format!("{PREFIX}{suffix}");
        assert_eq!(usize::from(wire.read_u16().await.unwrap()), topic.len());
        let mut bytes = vec![0; topic.len()];
        wire.read_exact(&mut bytes).await.unwrap();
        assert_eq!(bytes, topic.as_bytes());
        assert_eq!(wire.read_u8().await.unwrap(), 0x19);
        remaining -= 3 + topic.len();
    }
    assert_eq!(remaining, 0);
    let [hi, lo] = id.to_be_bytes();
    [
        0x90,
        11,
        hi,
        lo,
        0,
        1,
        1,
        1,
        1,
        1,
        1,
        1,
        u8::from(case != Case::PartialGrant),
    ]
}

async fn exchange(
    wire: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin),
    case: Case,
    commit: &Notify,
) {
    let grant = grant(wire, case).await;
    let event = format!("{PREFIX}evt");
    let (header, topic, size) = match case {
        Case::OverLimit => (0x32, event.as_str(), 1401),
        Case::Foreign => (0x32, "fms/v1/demo/dev/XYZ/evt", 23),
        Case::Retained => (0x33, event.as_str(), 23),
        Case::WrongQos => (0x30, event.as_str(), 23),
        Case::Rate | Case::Queue | Case::Bytes => {
            wire.write_all(&grant).await.unwrap();
            let (count, size) = match case {
                Case::Rate => (17, 1),
                Case::Bytes => (3, 16_384),
                _ => (3, 1),
            };
            for index in 1..=count {
                wire.write_all(&publication(0x30, &format!("{PREFIX}tlm/live"), size))
                    .await
                    .unwrap();
                if index == 1 || (case != Case::Queue && index < count) {
                    commit.notified().await;
                }
            }
            assert!(closed(wire).await);
            return;
        }
        _ => (0x32, event.as_str(), 23),
    };
    let mut batch = publication(header, topic, size);
    batch.extend(grant);
    wire.write_all(&batch).await.unwrap();
    if matches!(
        case,
        Case::PartialGrant | Case::OverLimit | Case::Foreign | Case::Retained | Case::WrongQos
    ) {
        assert!(closed(wire).await);
        return;
    }
    if case != Case::Accepted {
        commit.notify_one();
    }
    if case == Case::LongReceipt {
        assert!(closed(wire).await);
        return;
    }
    if case == Case::Accepted {
        assert_eq!(packet(wire).await, (0xc0, vec![]));
        wire.write_all(&[0xd0, 0]).await.unwrap();
        commit.notify_one();
    }
    let (kind, receipt) = packet(wire).await;
    assert_eq!(kind, 0x32);
    let topic = format!("{PREFIX}ack");
    assert_eq!(receipt.get(2..2 + topic.len()).unwrap(), topic.as_bytes());
    let ([high, low, properties], payload) = receipt
        .get(2 + topic.len()..)
        .unwrap()
        .split_first_chunk::<3>()
        .unwrap();
    assert_eq!(*properties, 0);
    assert_eq!(payload, [9; 55]);
    if case == Case::Interrupted {
        wire.write_all(&[0xe0, 0]).await.unwrap();
        assert!(closed(wire).await);
        return;
    }
    let reply = if case == Case::Denied {
        vec![0x40, 3, *high, *low, 0x87]
    } else {
        vec![0x40, 2, *high, *low]
    };
    wire.write_all(&reply).await.unwrap();
    if matches!(case, Case::Denied | Case::Revoked) {
        assert!(closed(wire).await);
        return;
    }
    assert_eq!(packet(wire).await, (0x40, vec![0, 5]));
    wire.write_all(&[0xe0, 0]).await.unwrap();
    assert!(closed(wire).await);
}

async fn exercise(case: Case) {
    let (listener, tls, config) = fixture().await;
    let dir = config.session_dir.clone();
    let mut subscriber = Subscriber::open(Config {
        host: config.host,
        port: config.port,
        ca: config.ca,
        certificate: config.certificate,
        private_key: config.private_key,
        client_id: config.client_id,
        session_dir: config.session_dir,
        org: "demo".into(),
        did: "ABC".into(),
        max_payload: if case == Case::Bytes { 16_384 } else { 1400 },
    })
    .unwrap();
    let commit = Notify::new();
    let peer = async {
        let mut wire = tls
            .accept(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        exchange(&mut wire, case, &commit).await;
    };
    tokio::time::timeout(Duration::from_secs(8), async {
        let (result, ()) = tokio::join!(Box::pin(subscriber.serve(Host(&commit, case))), peer);
        assert_eq!(
            result,
            Err(match case {
                Case::PartialGrant => Failure::Configuration,
                Case::Accepted | Case::Interrupted => Failure::Unavailable,
                _ => Failure::Rejected,
            })
        );
    })
    .await
    .unwrap();
    if case == Case::Interrupted {
        // A persisted unconfirmed receipt must never be auto-replayed.
        assert_eq!(
            subscriber.serve(Host(&commit, case)).await,
            Err(Failure::Session)
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn fresh_grants_and_commit_precede_receipt_then_manual_ack() {
    exercise(Case::Accepted).await;
}

#[tokio::test]
async fn failed_receipt_or_revocation_prevents_manual_ack() {
    for case in [
        Case::Denied,
        Case::Interrupted,
        Case::Revoked,
        Case::LongReceipt,
    ] {
        exercise(case).await;
    }
}

#[tokio::test]
async fn deny_partial_grant_and_illegal_publications_before_commit() {
    for case in [
        Case::PartialGrant,
        Case::OverLimit,
        Case::Foreign,
        Case::Retained,
        Case::WrongQos,
    ] {
        exercise(case).await;
    }
}

#[tokio::test]
async fn bound_live_copy_rate_bytes_and_pending_work() {
    for case in [Case::Rate, Case::Bytes, Case::Queue] {
        exercise(case).await;
    }
}
