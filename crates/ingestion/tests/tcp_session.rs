//! Replay the receiver without sockets, wall time, tasks or a database.
#![cfg(test)]
#[path = "tcp_session/schedule.rs"]
mod schedule;

use fleetiq_domain::{AssetId, TenantId, UnixTimeMillis};
use fleetiq_ingestion::{
    ProtocolChannelId,
    tcp_custody::{Acceptance, Disposition, Reason, RecordCopy, RoutePin},
    tcp_session::{Effect, End, Event, Profile, Reply, Session, Storage, Ticket},
};
use fleetiq_protocol_sdk::record_wire::RecordPins;
use std::num::NonZeroU64;

// rc.3 base.json, hello.
const HELLO: &[u8] = &[
    0, 0, 0, 0, 0, 0, 0, 17, 0xf1, 2, 1, 1, 0, 10, 67, 82, 49, 45, 48, 48, 48, 48, 49, 55, 1, 0, 0,
    0xcd, 0xd3,
];

fn session() -> Session {
    Session::new(NonZeroU64::MIN, Profile::Control)
}

#[test]
fn first_byte_sets_a_non_sliding_exclusive_deadline() {
    let mut s = session();
    assert_eq!(s.deadline(), None);
    assert_eq!(s.step(15, Event::Bytes(&HELLO[..3])), []);
    assert_eq!(s.deadline(), Some(30015));
    assert_eq!(s.step(30014, Event::Bytes(&HELLO[3..5])), []);
    assert_eq!(
        s.step(30015, Event::Bytes(&HELLO[5..])),
        [Effect::Close(End::Expired)]
    );
    assert_eq!(s.deadline(), None);
    assert_eq!(s.step(30016, Event::Bytes(HELLO)), []);
}

// rc.3 base.json, ping
const PING: &[u8] = &[
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0B, 0xF1, 0x02, 0x03, 0x01, 0x00, 0x04, 0x01, 0x23,
    0x45, 0x67, 0x01, 0x00, 0x00, 0xEC, 0xBE,
];
// rc.3 delivery.json, t800
const T800: &[u8] = &[
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x39, 0xF1, 0x02, 0x10, 0x01, 0x00, 0x32, 0x01, 0x00,
    0x01, 0x01, 0x00, 0x00, 0x00, 0x2A, 0x00, 0x00, 0x03, 0x20, 0x00, 0x00, 0x01, 0x8B, 0xCF, 0xE5,
    0x6B, 0x20, 0x00, 0x00, 0x00, 0x02, 0x03, 0x00, 0x17, 0x00, 0x01, 0x01, 0x00, 0x00, 0x03, 0x01,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x08, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
    0x01, 0x00, 0x00, 0xCF, 0xE3,
];
// rc.3 delivery.json, batch
const BATCH: &[u8] = &[
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x6D, 0xF1, 0x02, 0x10, 0x02, 0x00, 0x32, 0x01, 0x00,
    0x01, 0x01, 0x00, 0x00, 0x00, 0x2A, 0x00, 0x00, 0x03, 0x20, 0x00, 0x00, 0x01, 0x8B, 0xCF, 0xE5,
    0x6B, 0x20, 0x00, 0x00, 0x00, 0x02, 0x03, 0x00, 0x17, 0x00, 0x01, 0x01, 0x00, 0x00, 0x03, 0x01,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x08, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
    0x00, 0x32, 0x01, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x2A, 0x00, 0x00, 0x03, 0x21, 0x00, 0x00,
    0x01, 0x8B, 0xCF, 0xE5, 0x6B, 0x21, 0x00, 0x00, 0x00, 0x02, 0x03, 0x00, 0x17, 0x00, 0x01, 0x01,
    0x00, 0x00, 0x03, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x08, 0x00, 0x01, 0x02, 0x03,
    0x04, 0x05, 0x06, 0x07, 0x02, 0x00, 0x00, 0xD2, 0x13,
];

fn proof() -> Disposition {
    Disposition::Accepted {
        digest: [
            0xf8, 0xda, 0x26, 0xcd, 0x4f, 0xd0, 0x90, 0xeb, 0xf4, 0xa0, 0x44, 0x4c, 0x50, 0x49,
            0x15, 0xec,
        ],
        work: Box::new(Acceptance {
            work_id: 1,
            period: 0,
            received_at: UnixTimeMillis::new(0),
            pin: RoutePin {
                channel: ProtocolChannelId::new("bench").unwrap(),
                revision: 1.try_into().unwrap(),
                reader: RecordPins::reviewed("test.record".into(), "1".into(), b"fixture"),
            },
        }),
    }
}

fn ticket(effects: &[Effect]) -> Ticket {
    let [single] = effects else {
        panic!("expected one operation, got {effects:?}")
    };
    single.ticket().unwrap()
}

fn connected(profile: Profile) -> Session {
    let mut s = Session::new(NonZeroU64::MIN, profile);
    let auth = ticket(&s.step(0, Event::Bytes(HELLO)));
    let write = ticket(&s.step(1, Event::Authorized(auth, Some(NonZeroU64::MIN))));
    assert_eq!(s.step(2, Event::Written(write)), []);
    s
}

#[test]
fn explicit_profiles_and_handshake_fence_access() {
    let mut disabled = Session::new(NonZeroU64::MIN, Profile::default());
    assert_eq!(
        disabled.step(0, Event::Bytes(HELLO)),
        [Effect::Close(End::Disabled)]
    );
    let mut s = session();
    assert_eq!(s.step(0, Event::Bytes(T800)), [Effect::Close(End::Invalid)]);
    let mut s = session();
    let auth = ticket(&s.step(0, Event::Bytes(HELLO)));
    let reply = s.step(0, Event::Authorized(auth, None));
    assert_eq!(
        reply,
        [Effect::Write(ticket(&reply), None, Reply::Welcome(false))]
    );
    assert_eq!(
        s.step(1, Event::Written(ticket(&reply))),
        [Effect::Close(End::Refused)]
    );
    let mut s = connected(Profile::Control);
    assert_eq!(s.step(3, Event::Bytes(T800)), [Effect::Close(End::Invalid)]);
}

#[test]
fn every_split_and_coalesced_probes_preserve_order() {
    for split in 1..HELLO.len() {
        let mut s = session();
        assert_eq!(s.step(1, Event::Bytes(&HELLO[..split])), []);
        let auth = ticket(&s.step(2, Event::Bytes(&HELLO[split..])));
        assert_eq!(s.deadline(), None);
        assert_eq!(s.packet(auth), Some(HELLO));
    }
    let mut s = connected(Profile::Control);
    let replies = s.step(120_000, Event::Bytes(&[PING, PING, &PING[..5]].concat()));
    let first = ticket(&replies);
    let pong = Reply::Pong([1, 0x23, 0x45, 0x67]);
    assert_eq!(replies, [Effect::Write(first, s.owner(), pong)]);
    assert_eq!(s.deadline(), Some(150_000));
    let more = s.step(120_001, Event::Written(first));
    let second = ticket(&more);
    assert_ne!(first, second);
    assert_eq!(more, [Effect::Write(second, s.owner(), pong)]);
    assert_eq!(s.step(120_002, Event::Written(first)), []);
    assert_eq!(
        s.step(150_000, Event::Wake),
        [Effect::Cancel(second), Effect::Close(End::Expired)]
    );
}

#[test]
fn one_unknown_item_does_not_authorize_its_neighbor() {
    let mut s = connected(Profile::Records);
    let first = ticket(&s.step(3, Event::Bytes(BATCH)));
    assert_eq!(s.packet(first), Some(BATCH));
    let tenant = TenantId::new("bench").unwrap();
    let device = AssetId::new("device").unwrap();
    let original = RecordCopy::new(&tenant, &device, &T800[14..64]).unwrap();
    let more = s.step(4, Event::Stored(first, Storage::Unknown));
    let second = ticket(&more);
    assert_eq!(more, [Effect::Settle(second, NonZeroU64::MIN, 1)]);
    assert_eq!(
        s.step(5, Event::Stored(first, Storage::Proven(original, &proof()))),
        []
    );
    assert_eq!(
        s.step(
            6,
            Event::Stored(second, Storage::Proven(original, &proof()))
        ),
        [Effect::Close(End::Invalid)]
    );
}

#[test]
fn invalid_time_and_excess_input_fail_closed() {
    let mut s = session();
    assert_eq!(
        s.step(u64::MAX, Event::Bytes(&HELLO[..1])),
        [Effect::Close(End::Limit)]
    );
    let mut s = connected(Profile::Control);
    assert_eq!(s.step(1, Event::Wake), [Effect::Close(End::Limit)]);
    let mut s = session();
    assert_eq!(
        s.step(0, Event::Bytes(&[0; 1281])),
        [Effect::Close(End::Limit)]
    );
}

#[test]
fn quarantine_and_acceptance_require_the_original_bytes() {
    let tenant = TenantId::new("bench").unwrap();
    let device = AssetId::new("device").unwrap();
    let original = RecordCopy::new(&tenant, &device, &T800[14..64]).unwrap();
    let mut altered = original.body().to_vec();
    altered[49] ^= 1;
    let other = RecordCopy::new(&tenant, &device, &altered).unwrap();
    let mut s = connected(Profile::Records);
    let request = ticket(&s.step(3, Event::Bytes(T800)));
    assert_eq!(
        s.step(4, Event::Stored(request, Storage::Proven(other, &proof()))),
        [Effect::Close(End::Invalid)]
    );
    let mut s = connected(Profile::Records);
    let request = ticket(&s.step(3, Event::Bytes(T800)));
    let quarantine = Disposition::Quarantined {
        digest: original.digest(),
        alert_id: 1,
        period: 0,
        reason: Reason::SequenceCollision,
    };
    let effects = s.step(
        4,
        Event::Stored(request, Storage::Proven(original, &quarantine)),
    );
    let write = ticket(&effects);
    assert_eq!(
        effects,
        [Effect::Write(
            write,
            s.owner(),
            Reply::Receipt {
                key: original.identity(),
                digest: original.digest(),
                quarantined: true
            }
        )]
    );
    assert_eq!(s.step(5, Event::Written(write)), []);
    assert_eq!(s.capacity(), 1280);
}
