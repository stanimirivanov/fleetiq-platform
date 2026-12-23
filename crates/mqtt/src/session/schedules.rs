//! Poll the production owner one transition at a time. Only the broker event
//! source and the host's durability/authorization answers are scripted.
#![allow(clippy::unwrap_used, reason = "a missing test event is a failure")]
use super::*;
use fleetiq_test_support::settings;
use hegel::{TestCase, generators as gs};
use rumqttc::{ConnAck, ConnectReturnCode, Request, SubAck};
use std::{
    cell::Cell,
    task::{Context, Poll, Waker},
};
use tokio::{sync::Notify, time::advance};

const UP: &str = "fiq/v1/t/a/c/b/d/c/g/d/up";
const RECEIPT: &str = "fiq/v1/t/a/c/b/d/c/g/d/receipt";

#[derive(Default)]
struct Host {
    commit: Notify,
    confirm: Notify,
    authorize: Notify,
    calls: Cell<u8>,
}

impl Handler for Host {
    type Confirmation = u8;

    async fn accept(&self, topic: &str, payload: &[u8], _: SystemTime) -> Result<u8, Failure> {
        assert_eq!(topic, UP);
        self.calls.set(self.calls.get() + 1);
        self.commit.notified().await;
        self.confirm.notified().await;
        Ok(*payload.first().unwrap())
    }

    async fn receipt(&self, key: u8) -> Result<[u8; 50], Failure> {
        self.calls.set(self.calls.get() + 1);
        self.authorize.notified().await;
        Ok([key; 50])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Commit,
    Confirm,
    AckSent,
    Authorize,
    ReceiptSent,
    BrokerAck,
}

use Step::{AckSent, Authorize, BrokerAck, Commit, Confirm, ReceiptSent};
const STEPS: [Step; 6] = [Commit, Confirm, AckSent, Authorize, ReceiptSent, BrokerAck];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cut {
    Disconnect(Step),
    Cancel(Step),
    Expire(Step),
    Complete,
}

struct Peer {
    control: mpsc::Sender<Event>,
    packets: mpsc::Sender<Delivery>,
    requests: flume::Receiver<Request>,
}

impl Peer {
    fn open() -> (Self, Link) {
        let (tx, requests) = flume::bounded(1);
        let (control, responses) = mpsc::channel(2);
        let (packets, deliveries) = mpsc::channel(1);
        let client = AsyncClient::from_senders(tx);
        (
            Self {
                control,
                packets,
                requests,
            },
            Link {
                evidence: watch::channel(None).0,
                client,
                control: responses,
                deliveries,
            },
        )
    }

    fn subscribe(&self, resumed: bool, poll: &mut impl FnMut() -> Poll<Result<(), Failure>>) {
        self.control
            .try_send(Event::Incoming(Incoming::ConnAck(ConnAck {
                session_present: resumed,
                code: ConnectReturnCode::Success,
                properties: None,
            })))
            .unwrap();
        assert!(poll().is_pending());
        assert!(matches!(
            self.requests.try_recv(),
            Ok(Request::Subscribe(_))
        ));
        self.control
            .try_send(Event::Outgoing(Outgoing::Subscribe(1)))
            .unwrap();
        self.control
            .try_send(Event::Incoming(Incoming::SubAck(SubAck {
                pkid: 1,
                return_codes: vec![SubscribeReasonCode::Success(QOS)],
                properties: None,
            })))
            .unwrap();
    }

    fn deliver(&self, key: u8, id: u16) {
        let mut publish = Publish::new(UP, QOS, vec![key; 23], None);
        publish.pkid = id;
        self.packets
            .try_send(Delivery {
                arrival: Instant::now(),
                received: SystemTime::UNIX_EPOCH,
                publish,
            })
            .unwrap();
    }

    fn release(&self, step: Step, host: &Host, id: u16) {
        let event = match step {
            Commit => return host.commit.notify_one(),
            Confirm => return host.confirm.notify_one(),
            AckSent => Event::Outgoing(Outgoing::PubAck(id)),
            Authorize => return host.authorize.notify_one(),
            ReceiptSent => Event::Outgoing(Outgoing::Publish(9)),
            BrokerAck => Event::Incoming(Incoming::PubAck(PubAck::new(9, None))),
        };
        self.control.try_send(event).unwrap();
    }

    // Contract v1 permits exactly two requests. No other step, including
    // durability alone or the broker's final ACK, carries permission.
    fn check(&self, step: Step, id: u16, key: u8) {
        match step {
            Confirm => assert_eq!(
                self.requests.try_recv().unwrap(),
                Request::PubAck(PubAck::new(id, None))
            ),
            Authorize => assert_eq!(
                self.requests.try_recv().unwrap(),
                Request::Publish(Publish::new(RECEIPT, QoS::AtLeastOnce, vec![key; 50], None))
            ),
            _ => (),
        }
        assert!(self.requests.is_empty(), "unexpected request at {step:?}");
    }
}

async fn epoch(cut: Cut, id: u16, delay_ms: u64, old: Option<&Peer>) -> Peer {
    let (peer, link) = Peer::open();
    let host = Host::default();
    let mut receipts = VecDeque::new();
    let mut failures = 1;
    let disconnect = Notify::new();
    let network = async {
        disconnect.notified().await;
        Err(Unavailable)
    };
    let mut owner = Box::pin(link.run(network, &host, UP, RECEIPT, &mut receipts, &mut failures));
    let mut poll = || owner.as_mut().poll(&mut Context::from_waker(Waker::noop()));
    peer.subscribe(old.is_some(), &mut poll);
    let key = if old.is_some() { 8 } else { 7 };
    peer.deliver(key, id);
    assert!(poll().is_pending());
    assert_eq!(host.calls.get(), 1);
    assert!(peer.requests.is_empty(), "ACK before commit");
    if let Some(old) = old {
        // The reused packet number does not grant the old poller a route
        // into the new connection, even while the new accept is parked.
        assert!(
            old.control
                .try_send(Event::Outgoing(Outgoing::PubAck(id)))
                .is_err()
        );
        assert!(old.requests.is_disconnected() && old.requests.is_empty());
        assert!(poll().is_pending());
        assert!(peer.requests.is_empty());
    }
    advance(Duration::from_millis(delay_ms)).await;
    for step in STEPS {
        if cut == Cut::Cancel(step) {
            break;
        }
        peer.release(step, &host, id);
        if cut == Cut::Disconnect(step) || cut == Cut::Expire(step) {
            if cut == Cut::Disconnect(step) {
                disconnect.notify_one();
            } else {
                advance(Duration::from_millis(5000 - delay_ms)).await;
            }
            let calls = host.calls.get();
            let result = poll();
            assert!(peer.requests.is_empty(), "stale effect at {cut:?}");
            assert_eq!(host.calls.get(), calls, "stale callback at {cut:?}");
            assert_eq!(result, Poll::Ready(Err(Unavailable)));
            break;
        }
        assert!(poll().is_pending());
        peer.check(step, id, key);
        assert_eq!(
            host.calls.get(),
            if matches!(step, Commit | Confirm) {
                1
            } else {
                2
            }
        );
    }
    drop(owner);
    assert_eq!(failures, u8::from(cut != Cut::Complete));
    host.commit.notify_one();
    host.confirm.notify_one();
    host.authorize.notify_one();
    assert!(peer.requests.is_disconnected() && peer.requests.is_empty());
    peer
}

#[tokio::test(start_paused = true)]
async fn expiry_at_five_seconds_wins_even_against_a_ready_confirmation() {
    for step in STEPS {
        epoch(Cut::Expire(step), 5, 0, None).await;
    }
}

#[tokio::test(start_paused = true)]
async fn connection_loss_wins_every_simultaneous_callback() {
    for step in STEPS {
        let old = epoch(Cut::Disconnect(step), 5, 4999, None).await;
        epoch(Cut::Complete, 5, 4999, Some(&old)).await;
    }
}

#[hegel::test(settings())]
fn only_live_confirmations_authorize_one_ack_then_one_receipt(tc: TestCase) {
    let id = tc.draw(gs::integers::<u16>().min_value(1));
    let delay = tc.draw(gs::integers::<u64>().max_value(4999));
    let step = tc.draw(gs::sampled_from(STEPS.to_vec()));
    let cut = match tc.draw(gs::integers::<u8>().max_value(2)) {
        0 => Cut::Disconnect(step),
        1 => Cut::Cancel(step),
        _ => Cut::Expire(step),
    };
    tc.note(&format!(
        "packet {id}, {delay}ms, {cut:?}, reconnect using same packet ID"
    ));
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .unwrap()
        .block_on(async {
            let old = epoch(cut, id, delay, None).await;
            epoch(Cut::Complete, id, delay, Some(&old)).await;
        });
}

#[tokio::test(start_paused = true)]
async fn only_one_reply_per_ping_can_refresh_a_grant_and_refreshes_are_throttled() {
    let (evidence, mut updates) = watch::channel(Some((Observation::Subscribed, Instant::now())));
    let (packets, _deliveries) = mpsc::channel(1);
    let (responses, _control) = mpsc::channel(2);
    let (send, mut events) = mpsc::channel(1);
    let mut traffic = VecDeque::new();
    let mut network = std::pin::pin!(poll(
        async || Ok(events.recv().await.unwrap()),
        packets,
        responses,
        &mut traffic,
        UP,
        evidence
    ));
    let mut step = |event| {
        send.try_send(event).unwrap();
        assert!(
            network
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        let changed = updates.has_changed().unwrap();
        updates.borrow_and_update();
        changed
    };
    let request = || Event::Outgoing(Outgoing::PingReq);
    let reply = || Event::Incoming(Incoming::PingResp);
    advance(Duration::from_secs(10)).await;
    assert!(!step(reply()));
    assert!(!step(request()));
    assert!(step(reply()));
    assert!(!step(request()));
    assert!(!step(reply()));
    advance(Duration::from_secs(10)).await;
    assert!(!step(reply()));
    assert!(!step(request()));
    assert!(step(reply()));
}
