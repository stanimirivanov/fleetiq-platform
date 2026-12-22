//! Portable proposal checks independent of guest execution and process isolation.
#![cfg(test)]

use fleetiq_protocol_host::mqtt_gateway::{
    GatewayRejection::{IdentityMismatch, InvalidTurn},
    validate_live, validate_replay,
};
use fleetiq_protocol_sdk::{
    DecodedMeasurement, DecodedOutput, DecodedValue, DeviceEndpointId, ObservationQuality,
    SourceSignalId, UnitId, UnixTimeMillis,
    live_wire::{LiveReply, LiveRequest, LiveResponse, LiveTurn},
    replay_wire::{ReplayOutput, ReplayRequest, ReplayResponse, replay_fingerprint},
};

const FRAME: &[u8] = b"\x01abcdefghijklmnop\x04gw01\xff\xff\xff\xf9";

struct Reading {
    endpoint: &'static str,
    signal: &'static str,
    value: DecodedValue,
    quality: ObservationQuality,
    unit: Option<UnitId>,
    time: Option<UnixTimeMillis>,
}

fn output_with(change: fn(&mut Reading)) -> ReplayOutput {
    let mut reading = Reading {
        endpoint: "gateway",
        signal: "count",
        value: DecodedValue::Integer(-7),
        quality: ObservationQuality::Good,
        unit: None,
        time: None,
    };
    change(&mut reading);
    ReplayOutput::try_from_output(&DecodedOutput::new(
        DeviceEndpointId::new(reading.endpoint).unwrap(),
        SourceSignalId::new(reading.signal).unwrap(),
        DecodedMeasurement::new(reading.value, reading.unit, reading.quality).unwrap(),
        reading.time,
    ))
    .unwrap()
}

fn output() -> ReplayOutput {
    output_with(|_| {})
}

fn live() -> (LiveRequest, LiveResponse) {
    let request = LiveRequest {
        policy: 1,
        execution: replay_fingerprint(),
        package_id: "synthetic.mqtt-gateway".into(),
        package_version: "1".into(),
        artifact: vec![],
        unread: FRAME.to_vec(),
        state: vec![],
        identify: true,
    };
    let response = LiveResponse {
        execution: request.execution,
        turn: Some(LiveTurn {
            consumed: FRAME.len(),
            identity: Some(("gateway".into(), "gw01".into())),
            state: vec![],
            outputs: vec![output()],
            replies: vec![],
        }),
    };
    (request, response)
}

fn replay() -> (ReplayRequest, ReplayResponse) {
    let request = ReplayRequest {
        policy: 1,
        execution: replay_fingerprint(),
        package_id: "synthetic.mqtt-gateway".into(),
        package_version: "1".into(),
        artifact: vec![],
        frame: FRAME.to_vec(),
        state: vec![],
        world: "identity-v1".into(),
    };
    let response = ReplayResponse {
        policy: 1,
        execution: request.execution,
        state: vec![],
        outputs: vec![output()],
    };
    (request, response)
}

#[test]
fn matching_live_and_replay_proposals_produce_the_same_reading() {
    let (request, response) = live();
    let (claim, observation) = validate_live(&request, response, "gw01").unwrap();
    assert_eq!((claim.kind(), claim.value()), ("gateway", "gw01"));
    assert_eq!(observation.value(), &DecodedValue::Integer(-7));
    let (request, response) = replay();
    assert_eq!(validate_replay(&request, response).unwrap(), observation);
}

#[test]
fn live_requires_a_complete_identifying_turn_without_state_or_replies() {
    type Change = fn(&mut LiveRequest, &mut LiveResponse);
    let cases: &[(&str, Change)] = &[
        ("policy", |r, _| r.policy = 2),
        ("unrecognized execution", |r, s| {
            r.execution = [0; 32];
            s.execution = r.execution;
        }),
        ("different execution", |_, s| s.execution = [0; 32]),
        ("missing turn", |_, s| s.turn = None),
        ("no identification", |r, _| r.identify = false),
        ("input state", |r, _| r.state.push(1)),
        ("output state", |_, s| {
            s.turn.as_mut().unwrap().state.push(1);
        }),
        ("missing identity", |_, s| {
            s.turn.as_mut().unwrap().identity = None;
        }),
        ("short", |_, s| s.turn.as_mut().unwrap().consumed -= 1),
        ("long", |_, s| s.turn.as_mut().unwrap().consumed += 1),
    ];
    for (name, change) in cases {
        let (mut request, mut response) = live();
        change(&mut request, &mut response);
        assert_eq!(
            validate_live(&request, response, "gw01"),
            Err(InvalidTurn),
            "{name}"
        );
    }
    for durable in [false, true] {
        let (request, mut response) = live();
        response.turn.as_mut().unwrap().replies.push(LiveReply {
            bytes: vec![1],
            durable,
        });
        assert_eq!(validate_live(&request, response, "gw01"), Err(InvalidTurn));
    }
}

#[test]
fn claim_must_agree_with_both_the_wire_and_the_binding() {
    for (kind, identifier, binding) in [
        ("imei", "gw01", "gw01"),
        ("gateway", "gw02", "gw02"),
        ("gateway", "gw01", "gw02"),
    ] {
        let (request, mut response) = live();
        response.turn.as_mut().unwrap().identity = Some((kind.into(), identifier.into()));
        assert_eq!(
            validate_live(&request, response, binding),
            Err(IdentityMismatch)
        );
    }
}

#[test]
fn replay_requires_the_pinned_world_execution_policy_and_empty_state() {
    type Change = fn(&mut ReplayRequest, &mut ReplayResponse);
    let cases: &[(&str, Change)] = &[
        ("world", |r, _| r.world = "runtime-v1".into()),
        ("unsupported policy", |r, s| {
            r.policy = 2;
            s.policy = 2;
        }),
        ("different policy", |_, s| s.policy = 2),
        ("unrecognized execution", |r, s| {
            r.execution = [0; 32];
            s.execution = r.execution;
        }),
        ("different execution", |_, s| s.execution = [0; 32]),
        ("input state", |r, _| r.state.push(1)),
        ("output state", |_, s| s.state.push(1)),
    ];
    for (name, change) in cases {
        let (mut request, mut response) = replay();
        change(&mut request, &mut response);
        assert_eq!(
            validate_replay(&request, response),
            Err(InvalidTurn),
            "{name}"
        );
    }
}

#[test]
fn both_paths_require_exactly_one_unchanged_observation() {
    type Outputs = fn() -> Vec<ReplayOutput>;
    let cases: &[(&str, Outputs)] = &[
        ("none", Vec::new),
        ("duplicate", || vec![output(), output()]),
        ("endpoint", || vec![output_with(|r| r.endpoint = "main")]),
        ("signal", || vec![output_with(|r| r.signal = "temperature")]),
        ("count", || {
            vec![output_with(|r| r.value = DecodedValue::Integer(8))]
        }),
        ("type", || {
            vec![output_with(|r| r.value = DecodedValue::Text("-7".into()))]
        }),
        ("quality", || {
            vec![output_with(|r| r.quality = ObservationQuality::Uncertain)]
        }),
        ("unit", || {
            vec![output_with(|r| r.unit = Some(UnitId::new("m").unwrap()))]
        }),
        ("time", || {
            vec![output_with(|r| r.time = Some(UnixTimeMillis::new(1)))]
        }),
    ];
    for (name, outputs) in cases {
        let (request, mut response) = live();
        response.turn.as_mut().unwrap().outputs = outputs();
        assert_eq!(
            validate_live(&request, response, "gw01"),
            Err(InvalidTurn),
            "live {name}"
        );
        let (request, mut response) = replay();
        response.outputs = outputs();
        assert_eq!(
            validate_replay(&request, response),
            Err(InvalidTurn),
            "replay {name}"
        );
    }
}
