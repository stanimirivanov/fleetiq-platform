//! Synthetic software-gateway qualification through the real Linux children.
use super::{
    ADMISSION_BINARY, DECODE_BINARY, LIVE_BINARY, live_request, replay_request, run_released_worker,
};
use fleetiq_protocol_host::mqtt_gateway::{GatewayRejection, validate_live, validate_replay};
use fleetiq_protocol_sdk::{DecodedValue, live_wire::LiveRequest, replay_wire::ReplayRequest};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command};
use wit_component::ComponentEncoder;

fn build() -> Vec<u8> {
    build_guest("fleetiq-mqtt-gateway", "fleetiq_mqtt_gateway.wasm")
}

pub(super) fn build_guest(package: &str, filename: &str) -> Vec<u8> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = root.join("target/mqtt-guest");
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
            .arg(&target);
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

fn examples() -> Value {
    serde_json::from_str(include_str!("../../../../contracts/mqtt/v1/examples.json")).unwrap()
}

fn fixture(event: &Value) -> Vec<u8> {
    let text = event["payload"].as_str().unwrap();
    let (pairs, remainder) = text.as_bytes().as_chunks::<2>();
    assert_eq!(remainder, b"");
    assert!(
        text.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    pairs
        .iter()
        .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
        .collect()
}

fn request(artifact: &[u8], frame: &[u8]) -> LiveRequest {
    let mut request = live_request(artifact, frame);
    request.package_id = "synthetic.mqtt-gateway".into();
    request.state.clear();
    request.identify = true;
    request
}

fn live(request: &LiveRequest) -> Value {
    let result = run_released_worker(
        &mut Command::new(LIVE_BINARY),
        serde_json::to_vec(request).unwrap(),
    );
    assert_eq!(result.status.code(), Some(0));
    assert_eq!(result.stderr.as_slice(), b"");
    serde_json::from_slice(&result.stdout).unwrap()
}

fn replay_success(request: &ReplayRequest) -> Value {
    let result = run_released_worker(
        &mut Command::new(DECODE_BINARY),
        serde_json::to_vec(request).unwrap(),
    );
    assert_eq!(result.status.code(), Some(0));
    assert_eq!(result.stderr.as_slice(), b"");
    serde_json::from_slice(&result.stdout).unwrap()
}

fn qualify(request: &LiveRequest, identifier: &str, count: i64) {
    let response = live(request);
    let replay = replay_request(request);
    let recovered = replay_success(&replay);
    let outputs = json!([{"endpoint":"gateway","signal":"count","value":{"Integer":count},"quality":"good","unit":null,"time":null}]);
    assert_eq!(
        response,
        json!({"execution":request.execution,"turn":{
        "consumed":request.unread.len(),"identity":["gateway",identifier],"state":[],"outputs":outputs,"replies":[]}})
    );
    assert_eq!(
        recovered,
        json!({"execution":request.execution,"policy":1,"state":[],"outputs":outputs})
    );
    let (claim, output) = validate_live(
        request,
        serde_json::from_value(response).unwrap(),
        identifier,
    )
    .unwrap();
    assert_eq!((claim.kind(), claim.value()), ("gateway", identifier));
    assert_eq!(output.value(), &DecodedValue::Integer(count));
    assert_eq!(
        validate_replay(&replay, serde_json::from_value(recovered).unwrap()).unwrap(),
        output
    );
}

#[test]
fn gateway_payloads_are_identifiable_and_replay_exactly() {
    let artifact = build();
    let admitted = run_released_worker(
        Command::new(ADMISSION_BINARY).arg("identity-v1"),
        artifact.clone(),
    );
    assert_eq!(admitted.status.code(), Some(0));
    assert!(admitted.stdout.is_empty() && admitted.stderr.is_empty());
    let examples = examples();
    for name in ["A", "B", "C"] {
        let event = &examples["events"][name];
        qualify(
            &request(&artifact, &fixture(event)),
            "gw01",
            event["integer"].as_i64().unwrap(),
        );
    }
    for (identifier, count) in [
        ("0", i32::MIN),
        ("abcdefghijklmnopqrstuvwxyz012345", i32::MAX),
    ] {
        let mut frame = b"\x01abcdefghijklmnop".to_vec();
        frame.push(u8::try_from(identifier.len()).unwrap());
        frame.extend(identifier.as_bytes());
        frame.extend(count.to_be_bytes());
        qualify(&request(&artifact, &frame), identifier, i64::from(count));
    }
}

#[test]
fn well_formed_other_gateway_is_denied_by_the_host() {
    let mut frame = fixture(&examples()["events"]["A"]);
    frame[21] = b'2';
    let request = request(&build(), &frame);
    let response = live(&request);
    assert_eq!(response["turn"]["identity"], json!(["gateway", "gw02"]));
    assert_eq!(
        validate_live(&request, serde_json::from_value(response).unwrap(), "gw01"),
        Err(GatewayRejection::IdentityMismatch)
    );
}

fn rejected(request: &LiveRequest) {
    for (binary, input) in [
        (LIVE_BINARY, serde_json::to_vec(request).unwrap()),
        (
            DECODE_BINARY,
            serde_json::to_vec(&replay_request(request)).unwrap(),
        ),
    ] {
        let result = run_released_worker(&mut Command::new(binary), input);
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty() && result.stderr.is_empty());
    }
}

#[test]
fn malformed_frames_and_state_are_rejected_without_partial_effects() {
    let artifact = build();
    let a = fixture(&examples()["events"]["A"]);
    let mut request = request(&artifact, &a);
    let valid = live(&request);
    let mut invalid = vec![
        vec![],
        a[..a.len() - 1].to_vec(),
        [&a[..], &[0]].concat(),
        a.repeat(2),
        vec![0; 65537],
    ];
    for (offset, byte) in [(0, 2), (17, 0), (17, 5), (18, b'G'), (18, 0xff), (18, b'_')] {
        let mut frame = a.clone();
        frame[offset] = byte;
        invalid.push(frame);
    }
    for n in [0, 33] {
        let mut frame = a[..17].to_vec();
        frame.push(n);
        frame.extend(vec![b'x'; usize::from(n)]);
        frame.extend([0; 4]);
        invalid.push(frame);
    }
    for frame in invalid {
        request.unread = frame;
        rejected(&request);
        let mut forged = valid.clone();
        forged["turn"]["consumed"] = json!(request.unread.len());
        assert_eq!(
            validate_live(&request, serde_json::from_value(forged).unwrap(), "gw01"),
            Err(GatewayRejection::Format)
        );
    }
    request.unread = a;
    request.state.push(1);
    rejected(&request);
    assert_eq!(
        validate_live(&request, serde_json::from_value(valid).unwrap(), "gw01"),
        Err(GatewayRejection::InvalidTurn)
    );
}

#[test]
fn forged_child_success_cannot_supply_identity_or_extra_effects() {
    use GatewayRejection::{IdentityMismatch, InvalidTurn};
    let mut request = request(&build(), &fixture(&examples()["events"]["A"]));
    let valid = live(&request);
    let output = &valid["turn"]["outputs"][0];
    for (path, replacement, reason) in [
        ("/turn", Value::Null, InvalidTurn),
        ("/execution", json!(vec![0; 32]), InvalidTurn),
        ("/turn/consumed", json!(25), InvalidTurn),
        ("/turn/consumed", json!(27), InvalidTurn),
        ("/turn/state", json!([1]), InvalidTurn),
        (
            "/turn/replies",
            json!([{"bytes":[1],"durable":false}]),
            InvalidTurn,
        ),
        (
            "/turn/replies",
            json!([{"bytes":[1],"durable":true}]),
            InvalidTurn,
        ),
        ("/turn/identity", Value::Null, InvalidTurn),
        ("/turn/identity/0", json!("imei"), IdentityMismatch),
        ("/turn/outputs", json!([]), InvalidTurn),
        ("/turn/outputs", json!([output, output]), InvalidTurn),
        ("/turn/outputs/0/endpoint", json!("main"), InvalidTurn),
        ("/turn/outputs/0/signal", json!("temperature"), InvalidTurn),
        ("/turn/outputs/0/value", json!({"Integer":8}), InvalidTurn),
        ("/turn/outputs/0/value", json!({"Text":"-7"}), InvalidTurn),
        ("/turn/outputs/0/quality", json!("uncertain"), InvalidTurn),
        ("/turn/outputs/0/unit", json!("m"), InvalidTurn),
        ("/turn/outputs/0/time", json!(1), InvalidTurn),
    ] {
        let mut proposal = valid.clone();
        *proposal.pointer_mut(path).unwrap() = replacement;
        assert_eq!(
            validate_live(&request, serde_json::from_value(proposal).unwrap(), "gw01"),
            Err(reason),
            "{path}"
        );
    }
    // Even agreement with the mapping cannot override different wire evidence.
    let mut spoofed = valid.clone();
    spoofed["turn"]["identity"][1] = json!("gw02");
    assert_eq!(
        validate_live(&request, serde_json::from_value(spoofed).unwrap(), "gw02"),
        Err(IdentityMismatch)
    );
    request.identify = false;
    assert_eq!(
        validate_live(&request, serde_json::from_value(valid).unwrap(), "gw01"),
        Err(InvalidTurn)
    );
}

#[test]
fn replay_rejects_changed_execution_state_and_observations() {
    let request = replay_request(&request(&build(), &fixture(&examples()["events"]["A"])));
    let valid = replay_success(&request);
    for (path, replacement) in [
        ("/execution", json!(vec![0; 32])),
        ("/policy", json!(2)),
        ("/state", json!([1])),
        ("/outputs", json!([])),
        ("/outputs/0/value", json!({"Integer":8})),
    ] {
        let mut proposal = valid.clone();
        *proposal.pointer_mut(path).unwrap() = replacement;
        assert_eq!(
            validate_replay(&request, serde_json::from_value(proposal).unwrap()),
            Err(GatewayRejection::InvalidTurn),
            "{path}"
        );
    }
}
