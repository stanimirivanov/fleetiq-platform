//! The real Linux children either emit a complete turn or reject the batch.
#![cfg(test)]
#![cfg(target_os = "linux")]

use fleetiq_protocol_sdk::{
    DecodedValue,
    live_wire::{LiveRequest, LiveResponse},
    replay_wire::{ReplayOutput, ReplayRequest, ReplayResponse, replay_fingerprint},
};
use fleetiq_protocol_wasm::{IDENTITY_PROTOCOL_PACKAGE_WIT, PROTOCOL_PACKAGE_WIT};
use serde_json::json;
use std::{
    io::Write as _,
    process::{Command, Output, Stdio},
};
use wit_component::{ComponentEncoder, StringEncoding, embed_component_metadata};
use wit_parser::Resolve;

fn component() -> Vec<u8> {
    let source = format!("{PROTOCOL_PACKAGE_WIT}\n{IDENTITY_PROTOCOL_PACKAGE_WIT}");
    let mut resolve = Resolve::default();
    let package = resolve.push_str("test.wit", &source).unwrap();
    let world = resolve
        .select_world(&[package], Some("identity-protocol-package"))
        .unwrap();
    let mut module = wat::parse_str(include_str!("fixtures/ordered_readings.wat")).unwrap();
    embed_component_metadata(&mut module, &resolve, world, StringEncoding::UTF8, false).unwrap();
    ComponentEncoder::default()
        .module(&module)
        .unwrap()
        .validate(true)
        .encode()
        .unwrap()
}

fn run(binary: &str, request: &[u8]) -> Output {
    let mut child = Command::new(binary)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(request).unwrap();
    child.wait_with_output().unwrap()
}

fn execute(artifact: &[u8], frame: &[u8]) -> (Output, Output) {
    let live = LiveRequest {
        policy: 1,
        execution: replay_fingerprint(),
        package_id: "fixture.readings".into(),
        package_version: "1".into(),
        artifact: artifact.to_vec(),
        unread: frame.to_vec(),
        state: b"previous".to_vec(),
        identify: false,
    };
    let replay = ReplayRequest {
        policy: live.policy,
        execution: live.execution,
        package_id: live.package_id.clone(),
        package_version: live.package_version.clone(),
        world: "identity-v1".into(),
        artifact: live.artifact.clone(),
        frame: live.unread.clone(),
        state: live.state.clone(),
    };
    (
        run(
            env!("CARGO_BIN_EXE_fleetiq-protocol-live"),
            &serde_json::to_vec(&live).unwrap(),
        ),
        run(
            env!("CARGO_BIN_EXE_fleetiq-protocol-decode"),
            &serde_json::to_vec(&replay).unwrap(),
        ),
    )
}

fn readings(outputs: Vec<ReplayOutput>, expected: &DecodedValue) {
    let outputs = outputs
        .into_iter()
        .map(|wire| wire.into_output().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(outputs.len(), 2);
    assert_eq!(outputs[0].signal_id().as_str(), "count");
    assert_eq!(outputs[0].value(), &DecodedValue::Integer(42));
    assert_eq!(outputs[1].signal_id().as_str(), "sample");
    assert_eq!(outputs[1].value(), expected);
}

#[test]
fn children_emit_ordered_readings_with_only_the_effects_their_envelope_allows() {
    let artifact = component();
    let text = "é".repeat(4096);
    let frame = format!("T{text}");
    let (live, replay) = execute(&artifact, frame.as_bytes());
    assert_eq!(live.status.code(), Some(0), "live");
    assert_eq!(replay.status.code(), Some(0), "replay");
    let live: LiveResponse = serde_json::from_slice(&live.stdout).unwrap();
    let turn = live.turn.unwrap();
    assert_eq!(turn.consumed, frame.len());
    assert_eq!(turn.state, b"next");
    assert_eq!(
        serde_json::to_value(turn.replies).unwrap(),
        json!([{"bytes": [111, 107], "durable": true}])
    );
    let replay: ReplayResponse = serde_json::from_slice(&replay.stdout).unwrap();
    assert_eq!(replay.state, b"next");
    let expected = DecodedValue::Text(text);
    readings(turn.outputs, &expected);
    readings(replay.outputs, &expected);
}

fn assert_rejected(frame: &[u8]) {
    let (live, replay) = execute(&component(), frame);
    assert_eq!(
        [live.status.code(), replay.status.code()],
        [Some(2); 2],
        "live and replay rejection statuses"
    );
    for (path, result) in [("live", live), ("replay", replay)] {
        assert!(result.stdout.is_empty(), "{path} emitted a partial turn");
        assert!(result.stderr.is_empty(), "{path} disclosed diagnostics");
    }
}

#[test]
fn children_reject_oversized_text_without_emitting_any_effects() {
    assert_rejected(format!("T{}x", "é".repeat(4096)).as_bytes());
}

#[test]
fn children_reject_out_of_range_decimal_scale_without_emitting_any_effects() {
    assert_rejected(b"D1e-129");
}
