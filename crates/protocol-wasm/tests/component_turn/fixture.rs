//! Guest and host fixtures for public component turn tests.

use std::{
    convert::Infallible,
    num::{NonZeroU64, NonZeroUsize},
    time::Duration,
};

use fleetiq_protocol_host::{
    FramePoll, FrameProcessingGate, FrameProcessingLimits, SessionInputBuffer, SessionState,
    WireFrame,
};
use fleetiq_protocol_sdk::{FrameBoundary, SessionStateAction};
use fleetiq_protocol_wasm::{
    AdmittedProtocolComponent, ComponentAdmissionPolicy, InvocationBudget, PROTOCOL_PACKAGE_WIT,
    WasmSandbox,
};
use wit_component::{ComponentEncoder, StringEncoding, embed_component_metadata};
use wit_parser::Resolve;

#[derive(Clone, Copy)]
pub(super) enum Fixture {
    StatefulFrame,
    NeedMoreData,
    StateLengthFrame,
    OrderedEffects,
    OversizedFrame,
    FrameThenReject,
    PackageRejection,
    ZeroLengthFrame,
    ReplaceState,
    Infinite,
    Trap,
}

pub(super) fn compiled(fixture: Fixture) -> (WasmSandbox, AdmittedProtocolComponent) {
    let sandbox = sandbox();
    let component = admit(&sandbox, fixture);
    (sandbox, component)
}

pub(super) fn admit(sandbox: &WasmSandbox, fixture: Fixture) -> AdmittedProtocolComponent {
    let bytes = component(fixture);
    let policy = ComponentAdmissionPolicy::new(nonzero_usize(bytes.len()));
    sandbox
        .admit_protocol_component(package(), &bytes, policy)
        .expect("fixture implements the protocol-package world")
}

fn package() -> fleetiq_telemetry::ProtocolPackageRef {
    fleetiq_telemetry::ProtocolPackageRef::new(
        fleetiq_telemetry::ProtocolPackageId::new("fixture.protocol").unwrap(),
        fleetiq_telemetry::ProtocolPackageVersion::new("1").unwrap(),
    )
}

pub(super) fn budget() -> InvocationBudget {
    budget_with(NonZeroU64::new(1_000_000).unwrap(), Duration::from_secs(1))
}

pub(super) fn budget_with(fuel: NonZeroU64, wall_time: Duration) -> InvocationBudget {
    InvocationBudget::new(
        fuel,
        wall_time,
        nonzero_usize(1 << 20),
        nonzero_usize(1_000),
    )
    .unwrap()
}

fn component(fixture: Fixture) -> Vec<u8> {
    let mut module = core_module(fixture);
    let mut resolve = Resolve::default();
    let package = resolve
        .push_str("fixture.wit", PROTOCOL_PACKAGE_WIT)
        .expect("protocol-package WIT is valid");
    let world = resolve
        .select_world(&[package], Some("protocol-package"))
        .expect("protocol-package world exists");
    // Preserve the fixtures' existing WIT names; canonical naming is opt-in.
    embed_component_metadata(&mut module, &resolve, world, StringEncoding::UTF8, false)
        .expect("component metadata can be embedded");
    ComponentEncoder::default()
        .module(&module)
        .expect("fixture module is valid")
        .validate(true)
        .encode()
        .expect("fixture module can be componentized")
}

fn core_module(fixture: Fixture) -> Vec<u8> {
    let (locate_body, process_body) = match fixture {
        Fixture::StatefulFrame => (STATEFUL_FRAME, REQUIRE_FRESH_PROCESSING),
        Fixture::NeedMoreData => (EMPTY_SUCCESS, "unreachable"),
        Fixture::StateLengthFrame => (FRAME_FROM_STATE_LENGTH, EMPTY_SUCCESS),
        Fixture::OversizedFrame => (FOUR_BYTE_FRAME, EMPTY_SUCCESS),
        Fixture::FrameThenReject => (FOUR_BYTE_FRAME, PACKAGE_REJECTION),
        Fixture::PackageRejection => (PACKAGE_REJECTION, PACKAGE_REJECTION),
        Fixture::ZeroLengthFrame => (ZERO_BYTE_FRAME, EMPTY_SUCCESS),
        Fixture::ReplaceState => (EMPTY_SUCCESS, REPLACE_STATE),
        Fixture::Infinite => ("(loop $spin br $spin) unreachable", EMPTY_SUCCESS),
        Fixture::Trap => ("unreachable", "unreachable"),
        Fixture::OrderedEffects => {
            return wat::parse_str(include_str!("../fixtures/ordered_turn.wat"))
                .expect("ordered turn fixture is valid");
        }
    };

    wat::parse_str(format!(
        r#"
        (module
          (type $call (func (param i32 i32 i32 i32) (result i32)))
          (type $post (func (param i32)))
          (type $initialize (func))
          (memory (export "cm32p2_memory") 1)
          (global $heap (mut i32) (i32.const 1024))
          (global $calls (mut i32) (i32.const 0))
          (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|locate-frame")
                (type $call) (param i32 i32 i32 i32) (result i32)
            {locate_body}
          )
          (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|locate-frame_post")
                (type $post) (param i32))
          (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|process-frame")
                (type $call) (param i32 i32 i32 i32) (result i32)
            {process_body}
          )
          (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|process-frame_post")
                (type $post) (param i32))
          (func (export "cm32p2_realloc")
                (type $call) (param i32 i32 i32 i32) (result i32)
                (local $result i32)
            global.get $heap
            local.tee $result
            local.get 3
            i32.add
            global.set $heap
            local.get $result
          )
          (func (export "cm32p2_initialize") (type $initialize))
        )
        "#
    ))
    .expect("fixture core module is valid")
}

const EMPTY_SUCCESS: &str = "i32.const 0";

const STATEFUL_FRAME: &str = r"
    i32.const 0
    i32.const 0
    i32.store
    i32.const 4
    i32.const 1
    i32.store
    global.get $calls
    i32.const 1
    i32.add
    global.set $calls
    i32.const 8
    global.get $calls
    i32.store
    i32.const 0
";

const REQUIRE_FRESH_PROCESSING: &str = r"
    (if (global.get $calls) (then unreachable))
    (global.set $calls (i32.const 1))
    i32.const 0
";

const REPLACE_STATE: &str = r"
    i32.const 12
    i32.const 1
    i32.store
    i32.const 16
    i32.const 64
    i32.store
    i32.const 20
    i32.const 4
    i32.store
    i32.const 64
    i32.const 0x7478656e
    i32.store
    i32.const 0
";

const FRAME_FROM_STATE_LENGTH: &str = r"
    i32.const 0
    i32.const 0
    i32.store
    i32.const 4
    i32.const 1
    i32.store
    i32.const 8
    local.get 3
    i32.store
    i32.const 0
";

const FOUR_BYTE_FRAME: &str = r"
    i32.const 0
    i32.const 0
    i32.store
    i32.const 4
    i32.const 1
    i32.store
    i32.const 8
    i32.const 4
    i32.store
    i32.const 0
";

const ZERO_BYTE_FRAME: &str = r"
    i32.const 0
    i32.const 0
    i32.store
    i32.const 4
    i32.const 1
    i32.store
    i32.const 8
    i32.const 0
    i32.store
    i32.const 0
";

const PACKAGE_REJECTION: &str = r"
    i32.const 0
    i32.const 1
    i32.store
    i32.const 4
    i32.const 42
    i32.store
    i32.const 0
";

pub(super) fn sandbox() -> WasmSandbox {
    WasmSandbox::new(Duration::from_millis(2), nonzero_usize(1 << 20))
        .expect("test sandbox configuration is valid")
}

pub(super) fn nonzero_usize(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("test value is nonzero")
}

pub(super) fn state_with_limit(initial: &[u8], limit: usize) -> SessionState {
    let mut state = SessionState::new(nonzero_usize(limit));
    state
        .update(|_| {
            Ok::<_, Infallible>(SessionStateAction::Replace(
                initial.to_vec().into_boxed_slice(),
            ))
        })
        .unwrap();
    state
}

pub(super) fn buffer(bytes: &[u8]) -> SessionInputBuffer {
    let mut input = SessionInputBuffer::new(nonzero_usize(32));
    input.push(bytes).unwrap();
    input
}

pub(super) fn frame(bytes: &[u8]) -> WireFrame {
    let mut input = buffer(bytes);
    match input
        .poll_frame(|_| {
            Ok::<_, Infallible>(FrameBoundary::Frame {
                length: nonzero_usize(bytes.len()),
            })
        })
        .unwrap()
    {
        FramePoll::Frame(frame) => frame,
        FramePoll::NeedMoreData => panic!("complete fixture frame was not extracted"),
    }
}

pub(super) fn gate() -> FrameProcessingGate {
    FrameProcessingGate::new(FrameProcessingLimits::new(
        nonzero_usize(8),
        nonzero_usize(4),
        nonzero_usize(32),
        nonzero_usize(64),
    ))
}
