//! Exercise record admission and proposal validation through private child pipes.
#![cfg(test)]
#![cfg(target_os = "linux")]
use fleetiq_protocol_sdk::record_wire::{RecordPins, RecordRequest};
use std::{
    io::Write,
    process::{Command, Output, Stdio},
};
use wit_component::{ComponentEncoder, StringEncoding, embed_component_metadata};

fn component(wat: &str) -> Vec<u8> {
    let mut resolve = wit_parser::Resolve::default();
    let wit = resolve
        .push_str("record.wit", fleetiq_protocol_wasm::RECORD_WIT)
        .unwrap();
    let world = resolve.select_world(&[wit], Some("record-v1")).unwrap();
    encode(&resolve, world, wat::parse_str(wat).unwrap())
}

fn encode(
    resolve: &wit_parser::Resolve,
    world: wit_parser::WorldId,
    mut module: Vec<u8>,
) -> Vec<u8> {
    embed_component_metadata(&mut module, resolve, world, StringEncoding::UTF8, false).unwrap();
    ComponentEncoder::default()
        .module(&module)
        .unwrap()
        .validate(true)
        .encode()
        .unwrap()
}

fn run(binary: &str, args: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new(binary)
        .args(args)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

fn fixture() -> RecordRequest {
    let artifact = component(include_str!("fixtures/record.wat"));
    let pins = RecordPins::reviewed("test.record".into(), "1".into(), &artifact);
    let packet = vec![
        0, 0, 0, 0, 0, 0, 0, 11, 0xf1, 2, 3, 1, 0, 4, 1, 2, 3, 4, 1, 0, 0, 0xf5, 0x7d,
    ];
    RecordRequest {
        pins,
        artifact,
        packet,
    }
}

fn execute(request: &RecordRequest) -> Output {
    run(
        env!("CARGO_BIN_EXE_fleetiq-protocol-record"),
        &[],
        &serde_json::to_vec(request).unwrap(),
    )
}

#[test]
fn reviewed_record_only_guest_returns_a_checked_packet() {
    let request = fixture();
    let output = execute(&request);
    assert!(output.status.success(), "{:?}", output.status);
    let proposal: fleetiq_protocol_sdk::record_wire::PacketProposal =
        serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(proposal.kind, 3);
    assert_eq!(proposal.items.len(), 1);
    assert_eq!(proposal.items[0].offset, 14);
    assert_eq!(proposal.items[0].size, 4);
    for legacy in ["runtime-v1", "identity-v1"] {
        assert_eq!(
            run(
                env!("CARGO_BIN_EXE_fleetiq-protocol-admission"),
                &[legacy],
                &request.artifact
            )
            .status
            .code(),
            Some(2)
        );
    }
}

fn rejected(request: &RecordRequest) {
    let output = execute(request);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(output.stdout, Vec::<u8>::new());
}

fn modified(from: &str, to: &str) -> RecordRequest {
    let mut request = fixture();
    let source = include_str!("fixtures/record.wat");
    assert!(source.contains(from));
    request.artifact = component(&source.replace(from, to));
    request.pins = RecordPins::reviewed("test.record".into(), "1".into(), &request.artifact);
    request
}

#[test]
fn rejects_invented_span_without_emitting_a_partial_response() {
    rejected(&modified(r"\0e\00", r"\ff\ff"));
}

fn admit(artifact: &[u8]) -> Output {
    run(
        env!("CARGO_BIN_EXE_fleetiq-protocol-admission"),
        &["record-v1"],
        artifact,
    )
}

#[test]
fn admission_compiles_without_calling_and_denies_host_imports() {
    let trap = modified("i32.const 16)\n  (func", "unreachable)\n  (func");
    assert!(admit(&trap.artifact).status.success());
    rejected(&trap);
    let source = fleetiq_protocol_wasm::RECORD_WIT
        .replace("export reader;", "import clock: func(); export reader;");
    let mut resolve = wit_parser::Resolve::default();
    let wit = resolve.push_str("imports.wit", &source).unwrap();
    let world = resolve.select_world(&[wit], Some("record-v1")).unwrap();
    let module = wit_component::dummy_module(
        &resolve,
        world,
        wit_parser::ManglingAndAbi::Standard32,
        wit_component::IndexType::I32,
    );
    let artifact = encode(&resolve, world, module);
    assert_eq!(admit(&artifact).status.code(), Some(2));
}

#[test]
fn fails_closed_on_stale_pins_or_excessive_output() {
    let mut request = fixture();
    request.pins.execution[0] ^= 1;
    rejected(&request);
    let mut request = fixture();
    let replacement = modified("2048", "4096");
    assert!(execute(&replacement).status.success());
    request.artifact = replacement.artifact;
    rejected(&request);
    let mut request = fixture();
    request.pins.world = "identity-v1".into();
    rejected(&request);
    let mut request = fixture();
    request.pins.policy = 2;
    rejected(&request);
    rejected(&modified(r"\01\00\00\00", r"\11\00\00\00"));
}

#[test]
fn released_teltonika_keeps_legacy_admission_only() {
    let artifact = include_bytes!("fixtures/released-teltonika/qualification-1.wasm");
    for legacy in ["runtime-v1", "identity-v1"] {
        assert!(
            run(
                env!("CARGO_BIN_EXE_fleetiq-protocol-admission"),
                &[legacy],
                artifact
            )
            .status
            .success()
        );
    }
    assert_eq!(admit(artifact).status.code(), Some(2));
}

#[test]
fn checks_persistent_identity_including_zero_sequence() {
    let source = include_str!("fixtures/record.wat")
        .replace(r"\03\00", r"\11\00")
        .replace(
            r"\0e\00\04\00\00",
            r"\0e\00\0c\00\01\00\00\00\00\00\00\00\07\00\00\00",
        );
    let artifact = component(&source);
    let pins = RecordPins::reviewed("test.record".into(), "1".into(), &artifact);
    let mut request = RecordRequest {
        pins,
        artifact,
        packet: vec![
            0, 0, 0, 0, 0, 0, 0, 19, 0xf1, 2, 0x11, 1, 0, 12, 0, 0, 0, 0, 0, 0, 0, 7, 0, 0, 0, 0,
            1, 0, 0, 0xef, 0xbe,
        ],
    };
    let output = execute(&request);
    assert!(output.status.success());
    let response: fleetiq_protocol_sdk::record_wire::PacketProposal =
        serde_json::from_slice(&output.stdout).unwrap();
    let key = response.items[0].key.unwrap();
    assert_eq!((key.queue, key.boot, key.sequence), (0, 7, 0));
    request.packet[25] = 1;
    request.packet[29..].copy_from_slice(&[0x7f, 0xbf]);
    rejected(&request);
}
