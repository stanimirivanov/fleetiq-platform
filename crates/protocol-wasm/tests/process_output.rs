//! The real Linux children either emit a complete turn or reject the batch.
#![cfg(test)]
#![cfg(target_os = "linux")]

use fleetiq_protocol_sdk::{
    DecodedValue,
    live_wire::{LiveRequest, LiveResponse},
    replay_wire::{
        REPLAY_REQUEST_LIMIT, REPLAY_RESPONSE_LIMIT, ReplayOutput, ReplayRequest, ReplayResponse,
        replay_fingerprint,
    },
};
use fleetiq_protocol_wasm::{
    IDENTITY_PROTOCOL_PACKAGE_WIT, PROTOCOL_PACKAGE_WIT, live_turn, replay_frame,
};
use serde_json::json;
use std::{
    fs,
    io::{Read, Write as _},
    path::PathBuf,
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};
use wit_component::{ComponentEncoder, StringEncoding, embed_component_metadata};
use wit_parser::Resolve;

const ADMISSION_BINARY: &str = env!("CARGO_BIN_EXE_fleetiq-protocol-admission");
const DECODE_BINARY: &str = env!("CARGO_BIN_EXE_fleetiq-protocol-decode");
const LIVE_BINARY: &str = env!("CARGO_BIN_EXE_fleetiq-protocol-live");

fn component() -> Vec<u8> {
    identity_component(include_str!("fixtures/ordered_readings.wat"))
}

fn identity_component(wat: &str) -> Vec<u8> {
    let source = format!("{PROTOCOL_PACKAGE_WIT}\n{IDENTITY_PROTOCOL_PACKAGE_WIT}");
    let mut resolve = Resolve::default();
    let package = resolve.push_str("test.wit", &source).unwrap();
    let world = resolve
        .select_world(&[package], Some("identity-protocol-package"))
        .unwrap();
    let mut module = wat::parse_str(wat).unwrap();
    embed_component_metadata(&mut module, &resolve, world, StringEncoding::UTF8, false).unwrap();
    ComponentEncoder::default()
        .module(&module)
        .unwrap()
        .validate(true)
        .encode()
        .unwrap()
}

fn run(binary: &str, request: &[u8]) -> Output {
    run_with_stdout(binary, request, Stdio::piped())
}

fn run_with_stdout(binary: &str, request: &[u8], stdout: Stdio) -> Output {
    run_command(&mut Command::new(binary), request, stdout)
}

fn run_command(command: &mut Command, request: &[u8], stdout: Stdio) -> Output {
    let mut child = command
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(stdout)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(request).unwrap();
    child.wait_with_output().unwrap()
}

fn live_request(artifact: &[u8], frame: &[u8]) -> LiveRequest {
    LiveRequest {
        policy: 1,
        execution: replay_fingerprint(),
        package_id: "fixture.readings".into(),
        package_version: "1".into(),
        artifact: artifact.to_vec(),
        unread: frame.to_vec(),
        state: b"previous".to_vec(),
        identify: false,
    }
}

fn replay_request(live: &LiveRequest) -> ReplayRequest {
    ReplayRequest {
        policy: live.policy,
        execution: live.execution,
        package_id: live.package_id.clone(),
        package_version: live.package_version.clone(),
        world: "identity-v1".into(),
        artifact: live.artifact.clone(),
        frame: live.unread.clone(),
        state: live.state.clone(),
    }
}

fn execute(artifact: &[u8], frame: &[u8]) -> (Output, Output) {
    let live = live_request(artifact, frame);
    let replay = replay_request(&live);
    (
        run(LIVE_BINARY, &serde_json::to_vec(&live).unwrap()),
        run(DECODE_BINARY, &serde_json::to_vec(&replay).unwrap()),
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

#[test]
fn admission_rejects_bad_world_arguments_without_panicking() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt as _};

    for selector in [OsStr::new("unknown-v1"), OsStr::from_bytes(b"\xff")] {
        let rejected = Command::new(ADMISSION_BINARY)
            .env_clear()
            .arg(selector)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(rejected.status.code(), Some(78), "{selector:?}");
        assert_eq!(rejected.stdout.as_slice(), b"");
        assert_eq!(rejected.stderr.as_slice(), b"");
    }
}

#[test]
fn json_children_report_stdout_write_failure_as_unavailable() {
    let live = live_request(&component(), b"Tsample");
    let replay = replay_request(&live);
    for (binary, request) in [
        (LIVE_BINARY, serde_json::to_vec(&live).unwrap()),
        (DECODE_BINARY, serde_json::to_vec(&replay).unwrap()),
    ] {
        let stdout = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap();
        let unavailable = run_with_stdout(binary, &request, stdout.into());
        assert_eq!(unavailable.status.code(), Some(78), "{binary}");
        assert_eq!(unavailable.stderr.as_slice(), b"");
    }
}

#[test]
fn json_children_check_the_wire_limit_even_for_valid_requests() {
    let live = live_request(&component(), b"Tsample");
    let replay = replay_request(&live);
    for (binary, mut request) in [
        (LIVE_BINARY, serde_json::to_vec(&live).unwrap()),
        (DECODE_BINARY, serde_json::to_vec(&replay).unwrap()),
    ] {
        request.resize(usize::try_from(REPLAY_REQUEST_LIMIT).unwrap(), b' ');
        let at_limit = run(binary, &request);
        assert_eq!(at_limit.status.code(), Some(0), "{binary}");
        assert_ne!(at_limit.stdout.as_slice(), b"");

        request.push(b' ');
        let over_limit = run(binary, &request);
        assert_eq!(over_limit.status.code(), Some(2), "{binary}");
        assert_eq!(over_limit.stdout.as_slice(), b"");
    }
}

#[test]
fn json_children_reject_an_over_cap_aggregate_without_writing_stdout() {
    let artifact = identity_component(include_str!("fixtures/worker_turn.wat"));
    let mut live = live_request(&artifact, b"bulk");
    live.state.clear();
    let replay = replay_request(&live);
    for (binary, request, complete_response_size) in [
        (
            LIVE_BINARY,
            serde_json::to_vec(&live).unwrap(),
            serde_json::to_vec(&live_turn(live).unwrap()).unwrap().len(),
        ),
        (
            DECODE_BINARY,
            serde_json::to_vec(&replay).unwrap(),
            serde_json::to_vec(&replay_frame(replay).unwrap())
                .unwrap()
                .len(),
        ),
    ] {
        // The guest effects pass admission, framing and host output validation.
        assert!(complete_response_size as u64 > REPLAY_RESPONSE_LIMIT);
        let rejected = run(binary, &request);
        assert_eq!(rejected.status.code(), Some(2), "{binary}");
        assert!(
            rejected.stdout.is_empty(),
            "{binary} emitted {} bytes of an oversized response",
            rejected.stdout.len()
        );
        assert_eq!(rejected.stderr.as_slice(), b"");
    }
}

#[test]
fn live_child_identifies_only_a_complete_first_frame_with_its_original_state() {
    let artifact = identity_component(include_str!("fixtures/worker_turn.wat"));
    let mut request = live_request(&artifact, b"ope");
    request.state.clear();
    request.identify = true;

    let incomplete = run(LIVE_BINARY, &serde_json::to_vec(&request).unwrap());
    assert_eq!(incomplete.status.code(), Some(0));
    let incomplete: LiveResponse = serde_json::from_slice(&incomplete.stdout).unwrap();
    assert!(incomplete.turn.is_none());

    request.unread = b"openlater".to_vec();
    let first = run(LIVE_BINARY, &serde_json::to_vec(&request).unwrap());
    assert_eq!(first.status.code(), Some(0));
    let first: LiveResponse = serde_json::from_slice(&first.stdout).unwrap();
    let first = first.turn.unwrap();
    assert_eq!(first.consumed, 4);
    assert_eq!(first.identity, Some(("serial".into(), "unit-1".into())));
    assert_eq!(first.state, b"next!");
    assert_eq!(
        serde_json::to_value(first.replies).unwrap(),
        json!([
            {"bytes": [104, 101, 108, 100], "durable": true},
            {"bytes": [110, 111, 119], "durable": false}
        ])
    );

    request.unread.drain(..first.consumed);
    request.state = first.state;
    let invalid_first = run(LIVE_BINARY, &serde_json::to_vec(&request).unwrap());
    assert_eq!(invalid_first.status.code(), Some(2));
    assert_eq!(invalid_first.stdout.as_slice(), b"");

    request.identify = false;
    let continuation = run(LIVE_BINARY, &serde_json::to_vec(&request).unwrap());
    assert_eq!(continuation.status.code(), Some(0));
    let continuation: LiveResponse = serde_json::from_slice(&continuation.stdout).unwrap();
    let continuation = continuation.turn.unwrap();
    assert_eq!(continuation.consumed, 5);
    assert!(continuation.identity.is_none());
    assert_eq!(continuation.state, b"next!");
    assert_eq!(continuation.outputs.len(), 1);
    let output = continuation.outputs.into_iter().next().unwrap();
    assert_eq!(
        output.into_output().unwrap().value(),
        &DecodedValue::Text("next!".into())
    );
}

#[test]
fn replay_child_requires_one_exact_frame_and_emits_only_replay_effects() {
    let artifact = identity_component(include_str!("fixtures/worker_turn.wat"));
    let mut replay = replay_request(&live_request(&artifact, b"openlater"));
    replay.state.clear();
    let trailing = run(DECODE_BINARY, &serde_json::to_vec(&replay).unwrap());
    assert_eq!(trailing.status.code(), Some(2));
    assert_eq!(trailing.stdout.as_slice(), b"");

    replay.frame.truncate(4);
    let exact = run(DECODE_BINARY, &serde_json::to_vec(&replay).unwrap());
    assert_eq!(exact.status.code(), Some(0));
    let exact: ReplayResponse = serde_json::from_slice(&exact.stdout).unwrap();
    assert_eq!(exact.policy, 1);
    assert_eq!(exact.execution, replay.execution);
    assert_eq!(exact.state, b"next!");
    assert_eq!(exact.outputs.len(), 1);

    replay.execution = [0; 32];
    let incompatible = run(DECODE_BINARY, &serde_json::to_vec(&replay).unwrap());
    assert_eq!(incompatible.status.code(), Some(78));
    assert_eq!(incompatible.stdout.as_slice(), b"");
}

#[test]
fn admission_child_checks_the_artifact_limit_even_for_valid_components() {
    fn pad(mut artifact: Vec<u8>, size: usize) -> Vec<u8> {
        // Add an empty-name custom section with a four-byte ULEB128 payload
        // length and inert padding so both boundary artifacts are valid.
        let payload = size - artifact.len() - 5;
        artifact.push(0);
        for shift in [0, 7, 14] {
            artifact.push(u8::try_from((payload >> shift) & 0x7f).unwrap() | 0x80);
        }
        artifact.push(u8::try_from(payload >> 21).unwrap());
        artifact.resize(size, 0);
        artifact
    }

    let artifact = component();
    for (size, code) in [(8 * 1024 * 1024, 0), (8 * 1024 * 1024 + 1, 2)] {
        let response = run_command(
            Command::new(ADMISSION_BINARY).arg("identity-v1"),
            &pad(artifact.clone(), size),
            Stdio::piped(),
        );
        assert_eq!(response.status.code(), Some(code));
        assert_eq!(response.stdout.as_slice(), b"");
        assert_eq!(response.stderr.as_slice(), b"");
    }
}

fn run_released_worker(command: &mut Command, request: Vec<u8>) -> Output {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut child = command
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // Drain both streams while feeding stdin so pipe capacity cannot block the test.
    let mut input = child.stdin.take().unwrap();
    let stdin = thread::spawn(move || input.write_all(&request));
    let stdout = capture(child.stdout.take().unwrap(), REPLAY_RESPONSE_LIMIT);
    let stderr = capture(child.stderr.take().unwrap(), 4096);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap()
            && stdin.is_finished()
            && stdout.is_finished()
            && stderr.is_finished()
        {
            break Some(status);
        }
        if Instant::now() >= deadline {
            drop(child.kill());
            child.wait().unwrap();
            break None;
        }
        thread::sleep(Duration::from_millis(10));
    }
    .expect("released protocol worker exceeded its wall deadline");

    stdin.join().unwrap().unwrap();
    Output {
        status,
        stdout: stdout.join().unwrap(),
        stderr: stderr.join().unwrap(),
    }
}

fn capture(pipe: impl Read + Send + 'static, limit: u64) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        pipe.take(limit + 1).read_to_end(&mut bytes).unwrap();
        assert!(
            bytes.len() as u64 <= limit,
            "worker output exceeded {limit} bytes"
        );
        bytes
    })
}

#[test]
fn released_guest_admits_and_returns_a_complete_bounded_live_turn() {
    let artifact = include_bytes!("fixtures/released-teltonika/qualification-1.wasm");
    let admitted = run_released_worker(
        Command::new(ADMISSION_BINARY).arg("identity-v1"),
        artifact.to_vec(),
    );
    assert_eq!(admitted.status.code(), Some(0));
    assert_eq!(admitted.stdout.as_slice(), b"");
    assert_eq!(admitted.stderr.as_slice(), b"");

    let handshake = b"\x00\x0f123456789012345";
    let mut request = live_request(artifact, handshake);
    request.package_id = "vendor.teltonika".into();
    request.package_version = "qualification-1".into();
    request.state.clear();
    request.identify = true;

    let output = run_released_worker(
        &mut Command::new(LIVE_BINARY),
        serde_json::to_vec(&request).unwrap(),
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stderr.as_slice(), b"");
    let live: LiveResponse = serde_json::from_slice(&output.stdout).unwrap();
    let turn = live.turn.unwrap();
    assert_eq!(turn.consumed, handshake.len());
    assert_eq!(
        turn.identity,
        Some(("imei".into(), "123456789012345".into()))
    );
    assert_eq!(turn.state, [1]);
    assert!(turn.outputs.is_empty());
    assert_eq!(
        serde_json::to_value(turn.replies).unwrap(),
        json!([{"bytes": [1], "durable": false}])
    );

    // A complete handshake with invalid wire data is a finite rejection with no response effects.
    request.unread = b"\x00\x0f12345678901234x".to_vec();
    let output = run_released_worker(
        &mut Command::new(LIVE_BINARY),
        serde_json::to_vec(&request).unwrap(),
    );
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(output.stdout.as_slice(), b"");
    assert_eq!(output.stderr.as_slice(), b"");
}

fn build_guest(package: &str, filename: &str) -> Vec<u8> {
    build_profile(package, filename, "target/mqtt-guest", &[])
}

fn build_profile(package: &str, filename: &str, directory: &str, args: &[&str]) -> Vec<u8> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = root.join(directory);
    for operation in ["clippy", "build"] {
        let mut command = Command::new(env!("CARGO"));
        command
            .current_dir(&root)
            .args([
                operation,
                "--locked",
                "--release",
                "--target",
                "wasm32-unknown-unknown",
                "-p",
                package,
                "--target-dir",
            ])
            .arg(&target)
            .args(args);
        if operation == "clippy" {
            command.args(["--", "-D", "warnings"]);
        }
        let output = command.output().expect("pinned guest toolchain must run");
        assert!(
            output.status.success(),
            "guest {operation} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let module = fs::read(target.join("wasm32-unknown-unknown/release").join(filename)).unwrap();
    ComponentEncoder::default()
        .module(&module)
        .unwrap()
        .validate(true)
        .encode()
        .unwrap()
}

#[path = "process_output/mqtt.rs"]
mod mqtt;

#[path = "process_output/canrover.rs"]
mod canrover;
