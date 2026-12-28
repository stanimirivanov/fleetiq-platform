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
    Timing,
    Resumed,
    Single,
    SingleResume,
    PartialGrant,
    Uncommissioned,
    ReceiptCount,
    ReceiptBytes,
    OverLimit,
    Foreign,
    Retained,
    WrongQos,
    Rate,
    Bytes,
    Queue,
    Interrupted,
    Takeover,
    AuthorizationLost,
    Denied,
    Revoked,
    LongReceipt,
}

struct Host<'a>(&'a Notify, Case);

impl Handler for Host<'_> {
    type Confirmation = ();

    fn subscribed(&mut self, resumed: bool) -> impl Future<Output = Result<(), Failure>> {
        assert!(!resumed);
        assert!(self.1 != Case::PartialGrant);
        std::future::ready(if self.1 == Case::Uncommissioned {
            Err(Failure::Rejected)
        } else {
            Ok(())
        })
    }

    async fn publish_next(
        &mut self,
        sender: fleetiq_mqtt::canrover::Publisher<'_>,
    ) -> Result<bool, Failure> {
        assert!(self.1 == Case::Single);
        assert!(
            !sender
                .publish("fms/v1/demo/norm/ABC/tlm", vec![0; 16_384])
                .await?
        );
        Ok(false)
    }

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
                    | Case::Uncommissioned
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
        let size = match self.1 {
            Case::LongReceipt => 513,
            Case::ReceiptBytes => 512,
            _ => 55,
        };
        Ok(((), Some(vec![9; size])))
    }

    async fn receipt_observed(&self, (): &(), latency: Duration) {
        assert!(!matches!(
            self.1,
            Case::Denied | Case::Interrupted | Case::Revoked
        ));
        if self.1 == Case::Timing {
            assert!(latency < Duration::from_secs(5));
            self.0.notify_one();
            std::future::pending::<()>().await;
        }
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
    let resumed = u8::from(matches!(case, Case::Resumed | Case::SingleResume));
    if matches!(case, Case::Single | Case::SingleResume) {
        wire.write_all(&[0x20, 6, resumed, 0, 3, 0x21, 0, 1])
            .await
            .unwrap();
    } else {
        wire.write_all(&[0x20, 3, resumed, 0, 0]).await.unwrap();
    }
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

async fn read_receipt(wire: &mut (impl tokio::io::AsyncRead + Unpin), size: usize) -> [u8; 2] {
    assert_eq!(wire.read_u8().await.unwrap(), 0x32);
    let topic = format!("{PREFIX}ack");
    let len = topic.len() + 5 + size;
    let first = wire.read_u8().await.unwrap();
    let remaining = if first < 128 {
        usize::from(first)
    } else {
        usize::from(first & 127) + 128 * usize::from(wire.read_u8().await.unwrap())
    };
    assert_eq!(remaining, len);
    assert_eq!(usize::from(wire.read_u16().await.unwrap()), topic.len());
    let mut name = vec![0; topic.len()];
    wire.read_exact(&mut name).await.unwrap();
    assert_eq!(name, topic.as_bytes());
    let id = wire.read_u16().await.unwrap();
    assert_ne!(id, 0);
    assert_eq!(wire.read_u8().await.unwrap(), 0);
    let mut payload = vec![0; size];
    wire.read_exact(&mut payload).await.unwrap();
    assert_eq!(payload, vec![9; size]);
    id.to_be_bytes()
}

async fn receipt_limit(
    wire: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin),
    case: Case,
    commit: &Notify,
    event: &str,
) {
    let (limit, size) = if case == Case::ReceiptCount {
        (8, 55)
    } else {
        (4, 512)
    };
    // Fill the window, expire it exactly, fill again, then exceed one budget.
    for window in 0..2 {
        if window == 1 {
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        for _ in 0..limit {
            wire.write_all(&publication(0x32, event, 23)).await.unwrap();
            commit.notify_one();
            let [high, low] = read_receipt(wire, size).await;
            wire.write_all(&[0x40, 2, high, low]).await.unwrap();
            assert_eq!(packet(wire).await, (0x40, vec![0, 5]));
        }
    }
    wire.write_all(&publication(0x32, event, 23)).await.unwrap();
    commit.notify_one();
    assert!(closed(wire).await);
}

async fn exchange(
    wire: &mut (impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin),
    case: Case,
    commit: &Notify,
) {
    let grant = grant(wire, case).await;
    if matches!(case, Case::Takeover | Case::AuthorizationLost) {
        wire.write_all(&grant).await.unwrap();
        let reason = if case == Case::Takeover { 0x8e } else { 0x87 };
        wire.write_all(&[0xe0, 2, reason, 0]).await.unwrap();
        assert!(closed(wire).await);
        return;
    }
    let event = format!("{PREFIX}evt");
    if matches!(case, Case::ReceiptCount | Case::ReceiptBytes) {
        wire.write_all(&grant).await.unwrap();
        receipt_limit(wire, case, commit, &event).await;
        return;
    }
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
        Case::PartialGrant
            | Case::Uncommissioned
            | Case::OverLimit
            | Case::Foreign
            | Case::Retained
            | Case::WrongQos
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
    let [high, low] = read_receipt(wire, 55).await;
    if case == Case::Interrupted {
        wire.write_all(&[0xe0, 0]).await.unwrap();
        assert!(closed(wire).await);
        return;
    }
    let reply = if case == Case::Denied {
        vec![0x40, 3, high, low, 0x87]
    } else {
        vec![0x40, 2, high, low]
    };
    wire.write_all(&reply).await.unwrap();
    if matches!(case, Case::Denied | Case::Revoked) {
        assert!(closed(wire).await);
        return;
    }
    assert_eq!(packet(wire).await, (0x40, vec![0, 5]));
    if case == Case::Timing {
        commit.notified().await;
        wire.write_all(&publication(0x32, &event, 23))
            .await
            .unwrap();
        commit.notify_one();
        let [a, b] = read_receipt(wire, 55).await;
        wire.write_all(&[0x40, 2, a, b]).await.unwrap();
        assert_eq!(packet(wire).await, (0x40, vec![0, 5]));
    }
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
                Case::Takeover => Failure::Session,
                Case::Accepted | Case::Timing | Case::Interrupted => Failure::Unavailable,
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
        Case::Uncommissioned,
        Case::OverLimit,
        Case::Foreign,
        Case::Retained,
        Case::WrongQos,
    ] {
        exercise(case).await;
    }
}

#[tokio::test(start_paused = true)]
async fn bound_live_copy_rate_bytes_and_pending_work() {
    for case in [
        Case::Rate,
        Case::Bytes,
        Case::Queue,
        Case::ReceiptCount,
        Case::ReceiptBytes,
    ] {
        // Tokio auto-advances a paused clock while waiting for socket I/O.
        // Keep one blocking task active until the peer finishes or times out.
        let (done, wait) = std::sync::mpsc::channel();
        let guard = tokio::task::spawn_blocking(move || wait.recv_timeout(Duration::from_secs(8)));
        exercise(case).await;
        done.send(()).unwrap();
        guard.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn ownership_loss_and_broker_denial_are_terminal() {
    exercise(Case::Takeover).await;
    exercise(Case::AuthorizationLost).await;
}

struct Outbox<'a>(&'a std::cell::Cell<u8>);

impl Handler for Outbox<'_> {
    type Confirmation = ();

    fn subscribed(&mut self, resumed: bool) -> impl Future<Output = Result<(), Failure>> {
        assert_eq!(resumed, self.0.get() != 0);
        std::future::ready(Ok(()))
    }

    fn commit(
        &mut self,
        _: Delivery<'_>,
    ) -> impl Future<Output = Result<((), Option<Vec<u8>>), Failure>> {
        std::future::ready(Err(Failure::Rejected))
    }

    fn authorize(
        &mut self,
        (): &(),
        _: Effect<'_>,
    ) -> impl Future<Output = Result<impl Sized + '_, Failure>> {
        std::future::ready(Err::<(), _>(Failure::Rejected))
    }

    async fn publish_next(
        &mut self,
        sender: fleetiq_mqtt::canrover::Publisher<'_>,
    ) -> Result<bool, Failure> {
        let n = self.0.get();
        if n == 2 {
            return Ok(false);
        }
        assert!(
            sender
                .publish("fms/v1/demo/norm/ABC/tlm", vec![n; 16_384])
                .await?
        );
        self.0.set(n + 1);
        Ok(true)
    }
}

async fn output(wire: &mut (impl tokio::io::AsyncRead + Unpin), n: u8) -> [u8; 2] {
    assert_eq!(wire.read_u8().await.unwrap(), 0x32);
    let topic = b"fms/v1/demo/norm/ABC/tlm";
    let size = u8::try_from(topic.len()).unwrap();
    let mut prefix = [0; 5];
    wire.read_exact(&mut prefix).await.unwrap();
    assert_eq!(prefix, [128 + size + 5, 128, 1, 0, size]);
    let mut name = vec![0; topic.len()];
    wire.read_exact(&mut name).await.unwrap();
    assert_eq!(name, topic);
    let id = wire.read_u16().await.unwrap();
    assert_ne!(id, 0);
    assert_eq!(wire.read_u8().await.unwrap(), 0);
    let mut body = vec![0; 16_384];
    wire.read_exact(&mut body).await.unwrap();
    assert_eq!(body, vec![n; 16_384]);
    id.to_be_bytes()
}

#[tokio::test]
async fn delayed_puback_cannot_confirm_the_next_row_or_trigger_automatic_replay() {
    delayed_puback([Case::Accepted, Case::Resumed]).await;
}

#[tokio::test]
async fn one_in_flight_allows_distinct_packet_identifiers_on_the_same_connection() {
    delayed_puback([Case::Single, Case::SingleResume]).await;
}

async fn delayed_puback([first, second]: [Case; 2]) {
    let (listener, tls, config) = fixture().await;
    let dir = config.session_dir.clone();
    let mut subscriber = outbox(config);
    let confirmed = std::cell::Cell::new(0);
    for resumed in [false, true] {
        let peer = async {
            let mut wire = tls
                .accept(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            let grant = grant(&mut wire, if resumed { second } else { first }).await;
            wire.write_all(&grant).await.unwrap();
            if resumed {
                let [a, b] = output(&mut wire, 1).await;
                wire.write_all(&[0x40, 2, a, b]).await.unwrap();
                assert_eq!(packet(&mut wire).await, (0xc0, vec![]));
                wire.write_all(&[0xe0, 0]).await.unwrap();
            } else {
                let [a, b] = output(&mut wire, 0).await;
                wire.write_all(&[0x40, 2, a, b]).await.unwrap();
                assert_ne!(output(&mut wire, 1).await, [a, b]);
                wire.write_all(&[0x40, 2, a, b]).await.unwrap();
            }
            assert!(closed(&mut wire).await);
        };
        tokio::time::timeout(Duration::from_secs(8), async {
            let (result, ()) = tokio::join!(subscriber.serve(Outbox(&confirmed)), peer);
            assert_eq!(result, Err(Failure::Unavailable));
        })
        .await
        .unwrap();
        assert_eq!(confirmed.get(), if resumed { 2 } else { 1 });
    }
    fs::remove_dir_all(dir).unwrap();
}

fn outbox(config: super::Config) -> Subscriber {
    Subscriber::open_with_outbox(Config {
        host: config.host,
        port: config.port,
        ca: config.ca,
        certificate: config.certificate,
        private_key: config.private_key,
        client_id: config.client_id,
        session_dir: config.session_dir,
        org: "demo".into(),
        did: "ABC".into(),
        max_payload: 1400,
    })
    .unwrap()
}

#[tokio::test]
async fn queued_inputs_and_receipts_progress_while_a_subscriber_is_missing() {
    let (listener, tls, config) = fixture().await;
    let dir = config.session_dir.clone();
    let mut subscriber = outbox(config);
    let work = Notify::new();
    let peer = async {
        let mut wire = tls
            .accept(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        let rights = grant(&mut wire, Case::Single).await;
        let event = publication(0x32, &format!("{PREFIX}evt"), 23);
        let mut queued = event.clone();
        queued.extend(rights);
        wire.write_all(&queued).await.unwrap();
        work.notify_one();
        let first = read_receipt(&mut wire, 55).await;
        wire.write_all(&[0x40, 2, first[0], first[1]])
            .await
            .unwrap();
        assert_eq!(packet(&mut wire).await, (0x40, vec![0, 5]));
        let output = output(&mut wire, 0).await;
        assert_ne!(first, output);
        wire.write_all(&event).await.unwrap();
        work.notify_one();
        assert!(
            tokio::time::timeout(Duration::from_millis(150), wire.read_u8())
                .await
                .is_err()
        );
        wire.write_all(&[0x40, 4, output[0], output[1], 0x10, 0])
            .await
            .unwrap();
        let second = read_receipt(&mut wire, 55).await;
        assert_ne!(first, second);
        assert_ne!(output, second);
        wire.write_all(&[0x40, 2, second[0], second[1]])
            .await
            .unwrap();
        assert_eq!(packet(&mut wire).await, (0x40, vec![0, 5]));
        wire.write_all(&[0xe0, 0]).await.unwrap();
        assert!(closed(&mut wire).await);
    };
    tokio::time::timeout(Duration::from_secs(8), async {
        let (result, ()) = tokio::join!(subscriber.serve(Host(&work, Case::Single)), peer);
        assert_eq!(result, Err(Failure::Unavailable));
    })
    .await
    .unwrap();
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn blocked_receipt_observation_cannot_delay_settlement_or_the_next_input() {
    exercise(Case::Timing).await;
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Empty,
    Timing(usize),
}

struct QuietOutbox<'a> {
    probe: &'a Notify,
    trace: &'a std::cell::RefCell<Vec<Step>>,
}

impl Handler for QuietOutbox<'_> {
    type Confirmation = usize;

    fn subscribed(&mut self, resumed: bool) -> impl Future<Output = Result<(), Failure>> {
        assert!(!resumed);
        std::future::ready(Ok(()))
    }

    fn publish_next(
        &mut self,
        _: fleetiq_mqtt::canrover::Publisher<'_>,
    ) -> impl Future<Output = Result<bool, Failure>> {
        self.trace.borrow_mut().push(Step::Empty);
        self.probe.notify_one();
        std::future::ready(Ok(false))
    }

    fn commit(
        &mut self,
        input: Delivery<'_>,
    ) -> impl Future<Output = Result<(usize, Option<Vec<u8>>), Failure>> {
        assert_eq!(input.qos, 1);
        std::future::ready(Ok((input.payload.len(), Some(vec![9; 55]))))
    }

    fn authorize(
        &mut self,
        _: &usize,
        _: Effect<'_>,
    ) -> impl Future<Output = Result<impl Sized + '_, Failure>> {
        std::future::ready(Ok(()))
    }

    async fn receipt_observed(&self, size: &usize, _: Duration) {
        self.trace.borrow_mut().push(Step::Timing(*size));
        std::future::pending::<()>().await;
    }
}

#[tokio::test(start_paused = true)]
async fn empty_due_probes_preserve_sparse_receipt_timings_without_retrying_started_writes() {
    let (listener, tls, config) = fixture().await;
    let dir = config.session_dir.clone();
    let mut subscriber = outbox(config);
    let probe = Notify::new();
    let trace = std::cell::RefCell::new(Vec::new());
    let handler = QuietOutbox {
        probe: &probe,
        trace: &trace,
    };
    let (done, wait) = std::sync::mpsc::channel();
    let guard = tokio::task::spawn_blocking(move || wait.recv_timeout(Duration::from_secs(8)));
    let peer = async {
        let mut wire = tls
            .accept(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        let rights = grant(&mut wire, Case::Single).await;
        wire.write_all(&rights).await.unwrap();
        for size in 21..=23 {
            if size > 21 {
                tokio::time::advance(Duration::from_secs(1)).await;
            }
            if size == 23 {
                assert_eq!(packet(&mut wire).await, (0xc0, vec![]));
            }
            wire.write_all(&publication(0x32, &format!("{PREFIX}evt"), size))
                .await
                .unwrap();
            let [a, b] = read_receipt(&mut wire, 55).await;
            wire.write_all(&[0x40, 2, a, b]).await.unwrap();
            assert_eq!(packet(&mut wire).await, (0x40, vec![0, 5]));
            if size == 21 {
                tokio::time::advance(Duration::from_millis(125)).await;
            }
            probe.notified().await;
        }
        wire.write_all(&[0xd0, 0]).await.unwrap();
        wire.write_all(&[0xe0, 0]).await.unwrap();
        assert!(closed(&mut wire).await);
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(subscriber.serve(handler), peer)
    })
    .await
    .unwrap();
    done.send(()).unwrap();
    guard.await.unwrap().unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert_eq!(result, Err(Failure::Unavailable));
    assert_eq!(
        trace.into_inner(),
        [
            Step::Timing(21),
            Step::Empty,
            Step::Empty,
            Step::Timing(22),
            Step::Empty,
            Step::Timing(23),
        ]
    );
}
