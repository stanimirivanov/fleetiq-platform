//! `CANRover` conformance at the existing Linux process boundary.
use super::{
    ADMISSION_BINARY, DECODE_BINARY, LIVE_BINARY, live_request, replay_request, run_released_worker,
};
use fleetiq_canrover::{BootEvent, BootProfile, StableBytes};
use fleetiq_protocol_sdk::live_wire::{LiveDisposition, LiveRequest};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::process::Command;

fn build() -> Vec<u8> {
    super::build_guest("fleetiq-canrover", "fleetiq_canrover.wasm")
}

fn request(artifact: &[u8], frame: &[u8]) -> LiveRequest {
    let mut request = live_request(artifact, frame);
    request.package_id = "canrover.fms".into();
    request.state.clear();
    request
}

fn assert_identity(event: &BootEvent<'_>, boot: u32, sequence: u32) {
    let identity = event.identity();
    assert_eq!(identity.organisation(), "demo");
    assert_eq!(identity.device_id(), "CR1-000017");
    assert_eq!(identity.ring(), "e");
    assert_eq!(identity.boot().get(), boot);
    assert_eq!(identity.sequence(), sequence);
}

fn vectors() -> Value {
    serde_json::from_str(include_str!(
        "../../../../contracts/mqtt/canrover/v1/canrover-receipt-v1-vectors.json"
    ))
    .unwrap()
}

fn hex(field: &Value) -> Vec<u8> {
    let (pairs, rest) = field.as_str().unwrap().as_bytes().as_chunks::<2>();
    assert_eq!(rest, b"");
    pairs
        .iter()
        .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
        .collect()
}

const EVENT: &str = "fms/v1/demo/dev/CR1-000017/evt";

fn profile(artifact: &[u8]) -> BootProfile<'static> {
    BootProfile {
        org: "demo",
        did: "CR1-000017",
        max_payload: 1400,
        artifact_sha256: Sha256::digest(artifact).into(),
    }
}

#[test]
fn all_pinned_publications_match_the_independent_stable_bytes_and_digest() {
    let examples = vectors();
    let records = examples["records"].as_array().unwrap();
    assert_eq!(records.len(), 8);
    for record in records {
        let stable = StableBytes::from_publication(&hex(&record["publish_cbor_hex"])).unwrap();
        assert_eq!(stable.as_bytes(), hex(&record["digest_input_hex"]));
        assert_eq!(
            stable.digest().as_slice(),
            hex(&record["receipt_digest_hex"])
        );
    }
}

#[test]
fn boot_event_is_validated_without_identity_or_observation_proposals() {
    let artifact = build();
    let admitted = run_released_worker(
        Command::new(ADMISSION_BINARY).arg("identity-v1"),
        artifact.clone(),
    );
    assert_eq!(admitted.status.code(), Some(0));
    assert!(admitted.stdout.is_empty() && admitted.stderr.is_empty());
    let boot = boot_vector();
    let request = request(&artifact, &hex(&boot["publish_cbor_hex"]));
    let value = live(&request);
    assert_eq!(
        value,
        json!({"execution":request.execution,"turn":{"consumed":request.unread.len(),"identity":null,"state":[],"outputs":[],"replies":[]}})
    );
    let profile = profile(&artifact);
    let event = profile
        .validate_live(EVENT, &request, serde_json::from_value(value).unwrap())
        .unwrap();
    assert_identity(&event, 412, 1129);
    assert!(!event.history());
    assert_eq!(event.publication(), hex(&boot["publish_cbor_hex"]));
    assert_eq!(event.stable().as_bytes(), hex(&boot["digest_input_hex"]));
    assert_eq!(
        event.stable().digest().as_slice(),
        hex(&boot["receipt_digest_hex"])
    );
    let replay = replay_request(&request);
    let response = run_released_worker(
        &mut Command::new(DECODE_BINARY),
        serde_json::to_vec(&replay).unwrap(),
    );
    assert_eq!(response.status.code(), Some(0));
    assert_eq!(response.stderr.as_slice(), b"");
    assert_eq!(
        serde_json::from_slice::<Value>(&response.stdout).unwrap(),
        json!({"execution":request.execution,"policy":1,"state":[],"outputs":[]})
    );
}

fn boot_vector() -> Value {
    vectors()["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "E1-boot")
        .unwrap()
        .clone()
}

fn replace(frame: &[u8], old: &[u8], new: &[u8]) -> Vec<u8> {
    let pos = frame.windows(old.len()).position(|p| p == old).unwrap();
    [&frame[..pos], new, &frame[pos + old.len()..]].concat()
}

#[test]
fn rejects_partial_or_ambiguous_boot_events_without_effects() {
    let artifact = build();
    let frame = hex(&boot_vector()["publish_cbor_hex"]);
    let mut request = request(&artifact, &frame);
    let mut invalid = vec![
        [&frame[..], &[0]].concat(),
        frame[..frame.len() - 1].to_vec(),
        frame.repeat(2),
        vec![0; 16_385],
    ];
    for (old, new) in [
        (b"\xaba".as_slice(), b"\xb8\x0ba".as_slice()),
        (b"\xaba", b"\xaca"),
        (b"\xab", b"\xacab\x01"),
        (b"\xa3bfw", b"\xa4bfwa1bfw"),
        (b"\xa3bfw", b"\xa3bzz"),
        (b"\x19\x01\x9c", b"\x1a\x00\x00\x01\x9c"),
        (b"\x19\x04\x69", b"\x1b\x00\x00\x00\x01\x00\x00\x00\x00"),
        (b"\x19\x01\x9c", b"\x20"),
        (b"cevt", b"calm"),
        (b"device.boot", b"device.fail"),
        (b"bpv\x82\x01", b"bpv\x82\x02"),
        (b"bmt", b"bzz"),
        (b"csev\x00", b"csev\xf4"),
        (b"am\x19", b"at\x19"),
        (b"dslot\x00", b"dslot\xf9\x00\x00"),
        (b"dnone", b"dgnss"),
        (b"g1.2.0+0", b"g\xff.2.0+0"),
        (b"g1.2.0+0", b"g\x01.2.0+0"),
        (b"btp\x1b", b"btp\xfb"),
        (b"cdev", b"cfoo"),
    ] {
        invalid.push(replace(&frame, old, new));
    }
    for payload in invalid {
        request.unread = payload;
        let output = run_released_worker(
            &mut Command::new(LIVE_BINARY),
            serde_json::to_vec(&request).unwrap(),
        );
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty() && output.stderr.is_empty());
    }
    request.unread = frame;
    request.identify = true;
    let denied = run_released_worker(
        &mut Command::new(LIVE_BINARY),
        serde_json::to_vec(&request).unwrap(),
    );
    assert_eq!(denied.status.code(), Some(2));
    assert!(denied.stdout.is_empty() && denied.stderr.is_empty());
}

fn live(request: &LiveRequest) -> Value {
    let output = run_released_worker(
        &mut Command::new(LIVE_BINARY),
        serde_json::to_vec(request).unwrap(),
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stderr.as_slice(), b"");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn the_host_checks_original_evidence_and_denies_all_guest_effects() {
    use fleetiq_canrover::Rejection::{Format, InvalidTurn, Mismatch};
    let artifact = build();
    let mut profile = profile(&artifact);
    let frame = hex(&boot_vector()["publish_cbor_hex"]);
    let mut request = request(&artifact, &frame);
    let valid = live(&request);
    let success = || serde_json::from_value(valid.clone()).unwrap();
    let output = json!({"endpoint":"dev","signal":"boot","value":{"Integer":1},"quality":"good","unit":null,"time":null});
    for (path, replacement) in [
        ("/execution", json!(vec![0; 32])),
        ("/turn", Value::Null),
        ("/turn/consumed", json!(frame.len() - 1)),
        ("/turn/consumed", json!(frame.len() + 1)),
        ("/turn/identity", json!(["canrover", profile.did])),
        ("/turn/replies", json!([{"bytes":[1],"durable":true}])),
        ("/turn/replies", json!([{"bytes":[1],"durable":false}])),
        ("/turn/state", json!([0])),
        ("/turn/state", json!(vec![0; 16_385])),
        ("/turn/outputs", json!([output])),
        ("/turn/outputs", json!(vec![output; 1201])),
    ] {
        let mut candidate = valid.clone();
        *candidate.pointer_mut(path).unwrap() = replacement;
        let response = serde_json::from_value(candidate).unwrap();
        assert_eq!(
            profile
                .validate_live(EVENT, &request, response)
                .unwrap_err(),
            InvalidTurn,
            "{path}"
        );
    }
    for topic in [
        "fms/v1/demo/dev/CR1-000017/alm",
        "fms/v1/demo/norm/CR1-000017/evt",
        "fms/v1/demo/dev/CR1-000018/evt",
        "fms/v1/other/dev/CR1-000017/evt",
    ] {
        assert_eq!(
            profile
                .validate_live(topic, &request, success())
                .unwrap_err(),
            Mismatch
        );
    }
    profile.did = "+";
    assert_eq!(
        profile
            .validate_live("fms/v1/demo/dev/+/evt", &request, success())
            .unwrap_err(),
        Mismatch
    );
    profile.did = "CR1-000017";
    request.identify = true;
    assert_eq!(
        profile
            .validate_live(EVENT, &request, success())
            .unwrap_err(),
        InvalidTurn
    );
    request.identify = false;
    request.state.push(1);
    assert_eq!(
        profile
            .validate_live(EVENT, &request, success())
            .unwrap_err(),
        InvalidTurn
    );
    request.state.clear();
    request.artifact.push(1);
    assert_eq!(
        profile
            .validate_live(EVENT, &request, success())
            .unwrap_err(),
        Mismatch
    );
    request.artifact = artifact;
    for (old, new) in [
        (b"cevt".as_slice(), b"calm".as_slice()),
        (b"bpv\x82\x01", b"bpv\x82\x02"),
    ] {
        request.unread = replace(&frame, old, new);
        assert_eq!(
            profile
                .validate_live(EVENT, &request, success())
                .unwrap_err(),
            Format
        );
    }
    for claim in [b"cdidcBAD".as_slice(), b"corgcbad"] {
        request.unread = replace(&frame, b"csev", &[claim, b"csev"].concat());
        request.unread[0] = 0xac;
        let response = serde_json::from_value(live(&request)).unwrap();
        assert_eq!(
            profile
                .validate_live(EVENT, &request, response)
                .unwrap_err(),
            Mismatch
        );
    }
}

#[test]
fn the_guest_and_host_bound_complete_original_bytes_separately() {
    let artifact = build();
    let mut profile = profile(&artifact);
    let frame = hex(&boot_vector()["publish_cbor_hex"]);
    let mut request = request(&artifact, &frame);
    let mut extended = replace(&frame, b"ak", b"ah\xf5ak");
    extended[0] = 0xad;
    // Ascending text keys. The extension includes null, a source quality
    // code, nested publication names and a byte string up to the exact cap.
    extended.extend(b"dmore\xa3ah\xf6aq\x06btp\x59");
    extended.extend(
        u16::try_from(16_384 - extended.len() - 2)
            .unwrap()
            .to_be_bytes(),
    );
    extended.resize(16_384, 0xff);
    request.unread = extended;
    let valid = live(&request);
    let success = || serde_json::from_value(valid.clone()).unwrap();
    assert_eq!(
        profile
            .validate_live(EVENT, &request, success())
            .unwrap_err(),
        fleetiq_canrover::Rejection::Format
    );
    profile.max_payload = 16_384;
    let event = profile.validate_live(EVENT, &request, success()).unwrap();
    assert!(event.history());
    assert_eq!(event.publication(), request.unread);
    let mut expected = hex(&boot_vector()["digest_input_hex"]);
    expected[0] = 0xab;
    expected.extend(&request.unread[frame.len() + 3..]);
    assert_eq!(event.stable().as_bytes(), expected);
}

#[test]
fn device_time_and_claims_cannot_redefine_the_original_event() {
    let artifact = build();
    let frame = hex(&boot_vector()["publish_cbor_hex"]);
    let mut request = request(&artifact, &frame);
    let valid = live(&request);
    let profile = profile(&artifact);
    let mut other_ring = frame.clone();
    other_ring[0] = 0xac;
    other_ring.extend(b"dringat");
    let bad_time = replace(
        &frame,
        b"btp\x1b\x00\x00\x01\xa2\xa7\x73\x66\xf8",
        b"btp\x00",
    );
    let anchored = replace(
        &frame,
        b"am\x19\x03\x52",
        b"at\x1b\x00\x00\x01\xa2\xa7\x73\x66\xf8",
    );
    let anchored = replace(&anchored, b"\xa1csrcdnone", b"\xa2cage\x01csrcdgnss");
    let bad_acquisition = replace(
        &anchored,
        b"at\x1b\x00\x00\x01\xa2\xa7\x73\x66\xf8",
        b"at\x00",
    );
    for payload in [bad_time, other_ring, bad_acquisition] {
        request.unread = payload;
        let mut forged = valid.clone();
        forged["turn"]["consumed"] = json!(request.unread.len());
        assert_eq!(
            profile
                .validate_live(EVENT, &request, serde_json::from_value(forged).unwrap())
                .unwrap_err(),
            fleetiq_canrover::Rejection::Format
        );
        let result = run_released_worker(
            &mut Command::new(LIVE_BINARY),
            serde_json::to_vec(&request).unwrap(),
        );
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty() && result.stderr.is_empty());
    }
    request.unread = anchored;
    let event = profile
        .validate_live(
            EVENT,
            &request,
            serde_json::from_value(live(&request)).unwrap(),
        )
        .unwrap();
    assert_identity(&event, 412, 1129);
    assert_ne!(
        event.stable().as_bytes(),
        hex(&boot_vector()["digest_input_hex"])
    );
}

#[test]
fn the_creating_boot_starts_at_one_and_the_ring_sequence_can_start_at_zero() {
    let artifact = build();
    let frame = hex(&boot_vector()["publish_cbor_hex"]);
    let profile = profile(&artifact);
    let first = replace(&frame, b"\x19\x04\x69", b"\x00");
    let mut request = request(&artifact, &replace(&first, b"\x19\x01\x9c", b"\x01"));
    let valid = live(&request);
    let event = profile
        .validate_live(
            EVENT,
            &request,
            serde_json::from_value(valid.clone()).unwrap(),
        )
        .unwrap();
    assert_identity(&event, 1, 0);
    request.unread = replace(&first, b"\x19\x01\x9c", b"\x00");
    assert_eq!(
        profile
            .validate_live(EVENT, &request, serde_json::from_value(valid).unwrap())
            .unwrap_err(),
        fleetiq_canrover::Rejection::Format
    );
    let result = run_released_worker(
        &mut Command::new(LIVE_BINARY),
        serde_json::to_vec(&request).unwrap(),
    );
    assert_eq!(result.status.code(), Some(2));
    assert!(result.stdout.is_empty() && result.stderr.is_empty());
}

#[test]
fn boot_receipt_and_first_publication_comparison_use_the_event_ring() {
    let artifact = build();
    let profile = profile(&artifact);
    let frame = hex(&boot_vector()["publish_cbor_hex"]);
    let mut retry = replace(&frame, b"ak", b"ah\xf5ak");
    retry[0] = 0xac;
    let retry = replace(&retry, b"\x66\xf8", b"\x66\xf9");
    let request = request(&artifact, &retry);
    let event = profile
        .validate_live(
            EVENT,
            &request,
            serde_json::from_value(live(&request)).unwrap(),
        )
        .unwrap();
    assert!(event.matches_original(&frame, false));
    assert!(!event.matches_original(&frame, true));
    assert!(!event.matches_original(&replace(&frame, b"1.2.0", b"1.2.1"), false));
    assert!(!event.matches_original(&replace(&frame, b"btp\x1b", b"btp\x00"), false));
    // Deterministic map with one E1-boot entry and its published binary digest.
    assert_eq!(
        event.accepted_receipt(),
        hex(&json!(
            "a3626d746361636b6270768201006461636b738185616519019c190469686163636570746564505becc32e691fe8edfcb53cc772ad56d8"
        ))
    );
}

#[test]
fn only_an_explicit_guest_rejection_can_report_damaged_content() {
    let artifact = build();
    let mut frame = hex(&boot_vector()["publish_cbor_hex"]);
    frame.pop().unwrap();
    let mut request = request(&artifact, &frame);
    let classify = |input: &LiveRequest| {
        run_released_worker(
            &mut Command::new(LIVE_BINARY),
            serde_json::to_vec(&json!({"classify":input})).unwrap(),
        )
    };
    let rejection = classify(&request);
    assert_eq!(rejection.status.code(), Some(0));
    assert_eq!(rejection.stderr, b"");
    assert_eq!(
        serde_json::from_slice::<Value>(&rejection.stdout).unwrap(),
        json!({"PackageRejected":{"execution":request.execution,"consumed":frame.len(),"code":1}})
    );
    request.unread = hex(&boot_vector()["publish_cbor_hex"]);
    let intact = classify(&request);
    assert_eq!(intact.status.code(), Some(0));
    assert_eq!(intact.stderr, b"");
    let LiveDisposition::Processed(response) = serde_json::from_slice(&intact.stdout).unwrap()
    else {
        panic!("intact boot must complete the live turn");
    };
    let expected = profile(&artifact);
    let event = expected.validate_live(EVENT, &request, response).unwrap();
    assert_identity(&event, 412, 1129);
    request.unread = frame;
    request.artifact = vec![0];
    let failed = classify(&request);
    assert_eq!(failed.status.code(), Some(2));
    assert!(failed.stdout.is_empty() && failed.stderr.is_empty());
}

const RECOVER: &str = "fms/v1/demo/dev/CR1-000017/recover";

#[test]
fn normal_recovery_preserves_the_pinned_t1_comparison_without_accepting_telemetry() {
    // Independent wire image from the contract verifier.
    let wrapper = hex(&json!(concat!(
        "a7616219019b626d74677265636f766572627076820100627371194236637261775874",
        "a7616219019b617081a361668484190301004813e000789e4200ff183284190302024802",
        "5807083fe2010018328419030304450c760c6b4318328419040406410205636275730063",
        "737263626131626d30194844626d7463746c6d627076820100627371194236627471a163",
        "737263646e6f6e656472696e676174666469676573745029f073ee3725646c5dbd6588c4236d1e"
    )));
    assert_eq!(wrapper.len(), 182);
    assert_eq!(
        Sha256::digest(&wrapper).as_slice(),
        hex(&json!(
            "03788d4c1719f777011b3ce5ca961f591b82eb3a4aedf85421d5d685721ff122"
        ))
    );
    let host = profile(b"synthetic");
    let fleetiq_canrover::BootEvidence::Identified(record) =
        host.evidence(RECOVER, &wrapper).unwrap()
    else {
        panic!("verified recovery must retain the original identity");
    };
    assert_eq!(record.identity().ring(), "t");
    assert_eq!(record.identity().boot().get(), 411);
    assert_eq!(record.identity().sequence(), 16950);
    assert_eq!(
        record.stable().as_bytes(),
        hex(&vectors()["records"][0]["digest_input_hex"])
    );
    assert_eq!(record.content(), fleetiq_canrover::EventContent::Other);
}

#[test]
fn stored_recovery_matches_the_pinned_quarantine_and_never_proposes_observations() {
    let vector: Value = serde_json::from_str(include_str!(
        "../../../../contracts/mqtt/canrover/v1/canrover-stored-recovery-v1-vector.json"
    ))
    .unwrap();
    let wrapper = hex(&vector["recovery"]["recovery_cbor_hex"]);
    assert_eq!(wrapper.len(), 99);
    let artifact = build();
    let host = profile(&artifact);
    let fleetiq_canrover::BootEvidence::Identified(record) =
        host.evidence(RECOVER, &wrapper).unwrap()
    else {
        panic!("verified header and body must earn quarantine");
    };
    assert_eq!(record.stable().as_bytes(), hex(&vector["digest_input_hex"]));
    let receipt = record.quarantined_receipt();
    assert_eq!(receipt.len(), 58);
    assert_eq!(receipt, hex(&vector["receipt"]["receipt_cbor_hex"]));
    let request = request(&artifact, &wrapper);
    let result = run_released_worker(
        &mut Command::new(LIVE_BINARY),
        serde_json::to_vec(&json!({"classify":request})).unwrap(),
    );
    assert!(result.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap(),
        json!({"PackageRejected":{"execution":request.execution,"consumed":99,"code":1}})
    );
    host.verify_request(RECOVER, &request, request.execution, 99)
        .unwrap();
}

#[test]
fn normal_boot_recovery_requires_an_isolated_turn_on_the_exact_inner_record() {
    let wrapper = hex(&json!(concat!(
        "a7616219019c626d74677265636f766572627076820100627371190469637261775867",
        "aa616219019c6164a362667767312e322e302b306372737468706f7765725f6f6e64736c",
        "6f7400616b6b6465766963652e626f6f74616d190352626d746365767462707682010062",
        "7371190469627471a163737263646e6f6e65637365760063737263636465766472696e67",
        "616566646967657374505becc32e691fe8edfcb53cc772ad56d8"
    )));
    let artifact = build();
    let host = profile(&artifact);
    let fleetiq_canrover::BootEvidence::Identified(record) =
        host.evidence(RECOVER, &wrapper).unwrap()
    else {
        panic!("the wrapper should recover E1");
    };
    assert_eq!(record.content(), fleetiq_canrover::EventContent::Boot);
    let raw = hex(&boot_vector()["digest_input_hex"]);
    assert_eq!(record.stable().as_bytes(), raw);
    let request = request(&artifact, &raw);
    let response = serde_json::from_value(live(&request)).unwrap();
    let event = host
        .validate_recovered(RECOVER, &wrapper, &request, response)
        .unwrap();
    assert_identity(&event, 412, 1129);
    assert_eq!(event.publication(), wrapper);
    assert!(event.matches_original(&wrapper, false));
    assert!(!event.matches_original(&wrapper, true));
    assert_eq!(event.stable().as_bytes(), raw);
    assert!(!record.history());
}

#[test]
fn isolated_state_publications_are_stateless_and_validate_the_entire_frame() {
    let artifact = build();
    let examples: Value = serde_json::from_str(include_str!(
        "../../../../contracts/mqtt/canrover/v1/state-examples.json"
    ))
    .unwrap();
    for name in ["meta", "birth", "change", "hb", "will", "shutdown"] {
        let frame = hex(&examples[name]["cbor_hex"]);
        let input = request(&artifact, &frame);
        assert_eq!(
            live(&input),
            json!({"execution": input.execution, "turn":{"consumed":frame.len(),
                "identity":null,"state":[],"outputs":[],"replies":[]}})
        );
    }
}

#[test]
fn state_host_binds_metadata_to_the_commissioned_topic_and_unique_slots() {
    use fleetiq_canrover::{Damage, Origin, Snapshot};

    let examples: Value = serde_json::from_str(include_str!(
        "../../../../contracts/mqtt/canrover/v1/state-examples.json"
    ))
    .unwrap();
    let meta = hex(&examples["meta"]["cbor_hex"]);
    let topic = "fms/v1/demo/dev/CR1-000017/meta";
    let profile = profile(&[]);
    let Snapshot::Metadata { boot, lists, .. } = profile.snapshot(topic, &meta).unwrap() else {
        panic!("expected metadata")
    };
    assert_eq!(boot.get(), 1);
    assert_eq!(lists.len(), 2);
    assert_eq!(lists[0].slot, "a1");
    assert_eq!(lists[0].origin(), Origin::Template);
    assert_eq!(lists[0].hash(), Some(0x4683_4516));
    assert_eq!(lists[1].slot, "a2");
    assert_eq!(lists[1].origin(), Origin::Device);
    assert_eq!(lists[1].crc, 0x0102_0304);
    assert!(!format!("{lists:?}").contains("lab"));
    for wrong in [
        EVENT,
        "fms/v1/demo/dev/CR1-000017/status",
        "fms/v1/other/dev/CR1-000017/meta",
    ] {
        assert!(matches!(
            profile.snapshot(wrong, &meta),
            Err(Damage::Identity)
        ));
    }
    for (old, new) in [
        (b"CR1-000017".as_slice(), b"CR1-000018".as_slice()),
        (b"bpv\x82\x01", b"bpv\x82\x02"),
        (b"ba2", b"ba1"),
        (b"01020304", b"+1020304"),
        (b"cver\x01", b"cver\xf5"),
        (b"clim", b"cmim"),
    ] {
        assert!(profile.snapshot(topic, &replace(&meta, old, new)).is_err());
    }
    assert!(
        profile
            .snapshot(
                topic,
                &replace(&meta, b"bpv\x82\x01\x00", b"bpv\x82\x01\x01")
            )
            .is_ok()
    );
}

#[test]
fn isolated_state_rejects_malformed_lists_clocks_and_queue_reports() {
    let artifact = build();
    let examples: Value = serde_json::from_str(include_str!(
        "../../../../contracts/mqtt/canrover/v1/state-examples.json"
    ))
    .unwrap();
    let meta = hex(&examples["meta"]["cbor_hex"]);
    let change = hex(&examples["change"]["cbor_hex"]);
    for frame in [
        replace(&meta, b"ba2", b"ba1"),
        replace(&meta, b"bfwa1", b"bfw\x01"),
        replace(&meta, b"\xa9ab", b"\xaaab"),
        replace(&meta, b"bhw\xa2", b"bhw\xa3crev\x01"),
        replace(&change, b"bpv\x82\x01", b"bpv\x82\x02"),
        replace(&change, b"bcn\x01", b"bcn\x00"),
        replace(&change, b"bhb\x18<", b"bhb\x18;"),
        replace(&change, b"\x81kqueue.stuck", b"\x80"),
        replace(&change, b"ae\x82\x00\x01", b"ae\x81\x00"),
        replace(&change, b"calm\x80", b"calm\x81\xf6"),
        replace(&change, b"ae\x82\x00\x01", b"ae\x82\x02\x01"),
        replace(&change, b"at\x82\x00\x02", b"at\x82\x03\x02"),
        replace(&change, b"ae\x82\x00\x01", b"ae\x84\x00\x03\x02\x01"),
        replace(&change, b"at\x82\x00\x02", b"at\x84\x00\x02\x01\x02"),
        replace(
            &change,
            b"calm\x80",
            b"calm\x81\x84kcan.bus_offcdev\x01\x00",
        ),
        replace(&change, b"calm\x80", b"calm\x81\x84kcan.bus_offba1\x00\x00"),
        replace(&change, b"bevfchange", b"bevclwt"),
    ] {
        let output = run_released_worker(
            &mut Command::new(LIVE_BINARY),
            serde_json::to_vec(&request(&artifact, &frame)).unwrap(),
        );
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty() && output.stderr.is_empty());
    }
}

#[test]
fn application_guest_checks_diagnostics_and_future_events_without_effects() {
    // Separate output so parallel tests never substitute the boot-only guest.
    let artifact = super::build_profile(
        "fleetiq-canrover",
        "fleetiq_canrover.wasm",
        "target/application-guest",
        &["--features", "application-records"],
    );
    let admitted = run_released_worker(
        Command::new(ADMISSION_BINARY).arg("identity-v1"),
        artifact.clone(),
    );
    assert_eq!(admitted.status.code(), Some(0));
    let examples = vectors();
    let diag = examples["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "T5-diagnostics")
        .unwrap();
    let alarm = examples["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "E2-alarm")
        .unwrap();
    let active = hex(&alarm["publish_cbor_hex"]);
    let clear = replace(
        &replace(&active, b"factive", b"gcleared"),
        b"bsq\x19\x04k",
        b"bsq\x19\x04l",
    );
    let frame = hex(&diag["publish_cbor_hex"]);
    let event = replace(
        &hex(&boot_vector()["publish_cbor_hex"]),
        b"device.boot",
        b"device.fail",
    );
    let report = b"\xaaab\x19\x01\x9cad\xa5bto\x09dfrom\x07drecs\x02dringaeestuck\x01akmqueue.droppedam\x19\x03\xe8bmtcevtbpv\x82\x01\x00bsq\x19\x04ibtq\xa1csrcdnonecsev\x02csrccdev";
    let reset = b"\xaaab\x19\x01\x9cad\xa2cwhyfbrokendringatakkqueue.resetam\x19\x03\xe8bmtcevtbpv\x82\x01\x00bsq\x19\x04ibtq\xa1csrcdnonecsev\x02csrccdev";
    for bytes in [
        &frame,
        &reset.to_vec(),
        &hex(&diag["digest_input_hex"]),
        &active,
        &hex(&alarm["digest_input_hex"]),
        &clear,
        &replace(
            &replace(&active, b"bpv\x82\x01\x00", b"bpv\x82\x01\x01"),
            b"kcan.bus_off",
            b"lfuture.alarm",
        ),
        &event,
        &report.to_vec(),
    ] {
        let request = request(&artifact, bytes);
        assert_eq!(
            live(&request),
            json!({"execution":request.execution,"turn":{"consumed":bytes.len(),"identity":null,"state":[],"outputs":[],"replies":[]}})
        );
    }
    for bytes in [
        replace(&active, b"fdevice", b"eequip"),
        replace(&active, b"cdev", b"ba1"),
        replace(&active, b"caid\x19\x04k", b"caid\x19\x04j"),
        replace(&active, b"factive", b"gcleared"),
        replace(&active, b"cbus", b"cbuz"),
        replace(&active, b"cbus\x00", b"cbus\x10"),
        replace(&active, b"csev\x03", b"csev\x02"),
        replace(&active, b"can.bus_off", b"device.boot"),
        replace(&frame, b"ddrop\x00", b"ddrop\x20"),
        replace(&frame, b"ddrop\x00", b"dquar\xf5"),
        replace(&frame, b"bup", b"buz"),
        replace(&frame, b"gnss", b"none"),
        replace(&event, b"device.fail", b"device..bad"),
        replace(&event, b"kdevice.fail", b"kdata.future"),
        replace(report, b"dringae", b"dringax"),
        replace(report, b"bsq\x19\x04i", b"bsq\x09"),
        replace(reset, b"dringat", b"dringax"),
        replace(reset, b"cwhy", b"cbad"),
        replace(report, b"estuck\x01", b"estuck\x03"),
        replace(report, b"dfrom\x07", b"dfrom\x0a"),
        replace(report, b"drecs\x02", b"drecs\x00"),
        replace(&event, b"csev\x00", b"csev\x05"),
        replace(&event, b"cdev", b"ba0"),
        replace(
            &hex(&boot_vector()["publish_cbor_hex"]),
            b"csev\x00",
            b"csev\x01",
        ),
    ] {
        let denied = run_released_worker(
            &mut Command::new(LIVE_BINARY),
            serde_json::to_vec(&request(&artifact, &bytes)).unwrap(),
        );
        assert_eq!(denied.status.code(), Some(2));
        assert!(denied.stdout.is_empty() && denied.stderr.is_empty());
    }
}

#[test]
fn isolated_device_anchor_must_match_the_creating_boot_and_wire_ranges() {
    // Separate output so parallel tests never substitute the boot-only guest.
    let artifact = super::build_profile(
        "fleetiq-canrover",
        "fleetiq_canrover.wasm",
        "target/application-guest",
        &["--features", "application-records"],
    );
    let anchor = hex(&json!(
        include_str!("../../../canrover/tests/fixtures/anchor.hex").trim()
    ));
    let turn = request(&artifact, &anchor);
    let response = live(&turn);
    assert_eq!(
        response,
        json!({"execution":turn.execution,"turn":{"consumed":anchor.len(),"identity":null,"state":[],"outputs":[],"replies":[]}})
    );
    let profile = profile(&artifact);
    let validated = profile
        .validate_live(EVENT, &turn, serde_json::from_value(response).unwrap())
        .unwrap();
    assert_identity(&validated, 412, 1130);
    let source = fleetiq_canrover::ApplicationRecord::read(
        validated.stable().as_bytes(),
        "demo",
        "CR1-000017",
        fleetiq_canrover::QueueRing::Event,
        412,
        1130,
    )
    .unwrap();
    assert_eq!(source.anchor, Some((19_600, 1_798_105_687_600)));
    for bytes in [
        replace(&anchor, b"ab\x19\x01\x9c", b"ab\x19\x01\x9b"),
        replace(
            &anchor,
            b"am\x19L\x90",
            b"am\x1b\x00\x00\x00\x01\x00\x00\x00\x00",
        ),
        replace(&anchor, b"at\x1b", b"ax\x1b"),
    ] {
        let denied = run_released_worker(
            &mut Command::new(LIVE_BINARY),
            serde_json::to_vec(&request(&artifact, &bytes)).unwrap(),
        );
        assert_eq!(denied.status.code(), Some(2));
        assert!(denied.stdout.is_empty() && denied.stderr.is_empty());
    }
}

#[path = "canrover/battery.rs"]
mod battery;
