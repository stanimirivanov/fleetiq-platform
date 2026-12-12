use std::{num::NonZeroU64, time::Duration};

use fleetiq_protocol_host::FramePoll;
use fleetiq_protocol_wasm::{
    ComponentOutputError, InvocationError, ProtocolComponentInvocationError,
    ProtocolFramePollError, WasmSandbox,
};

use super::{
    fixture::{
        Fixture, admit, budget, budget_with, buffer, compiled, nonzero_usize, state_with_limit,
    },
    with_watchdog,
};

#[test]
fn current_session_state_drives_framing_and_only_the_frame_prefix_is_removed() {
    let (sandbox, component) = compiled(Fixture::StateLengthFrame);
    let state = state_with_limit(b"xyz", 16);
    let mut input = buffer(b"abcde");

    let polled = sandbox
        .poll_component_frame(&component, budget(), &state, &mut input)
        .unwrap();

    assert!(polled.report().fuel_consumed() > 0);
    let debug = format!("{polled:?}");
    assert!(!debug.contains("abc"));
    let (outcome, report) = polled.into_parts();
    let FramePoll::Frame(frame) = outcome else {
        panic!("state length should identify one complete frame");
    };
    assert_eq!(frame.as_bytes(), b"abc");
    assert_eq!(input.as_bytes(), b"de");
    assert!(report.fuel_consumed() > 0);
}

#[test]
fn need_more_data_preserves_all_unread_input() {
    let (sandbox, component) = compiled(Fixture::NeedMoreData);
    let state = state_with_limit(b"", 16);
    let mut input = buffer(b"fragment");

    let polled = sandbox
        .poll_component_frame(&component, budget(), &state, &mut input)
        .unwrap();

    assert_eq!(polled.outcome(), &FramePoll::NeedMoreData);
    assert_eq!(input.as_bytes(), b"fragment");
    assert!(polled.report().fuel_consumed() > 0);
}

#[test]
fn package_rejection_preserves_all_unread_input() {
    let (sandbox, component) = compiled(Fixture::PackageRejection);
    let state = state_with_limit(b"state", 16);
    let mut input = buffer(b"private-frame");

    let error = sandbox
        .poll_component_frame(&component, budget(), &state, &mut input)
        .unwrap_err();

    assert_eq!(input.as_bytes(), b"private-frame");
    assert!(matches!(
        error,
        ProtocolFramePollError::Invocation(
            ProtocolComponentInvocationError::PackageRejected {
                code: 42,
                report,
            }
        ) if report.fuel_consumed() > 0
    ));
}

#[test]
fn frame_longer_than_the_inspected_buffer_is_rejected_without_consumption() {
    let (sandbox, component) = compiled(Fixture::OversizedFrame);
    let state = state_with_limit(b"", 16);
    let mut input = buffer(b"abc");

    let error = sandbox
        .poll_component_frame(&component, budget(), &state, &mut input)
        .unwrap_err();

    assert_eq!(input.as_bytes(), b"abc");
    assert!(matches!(
        error,
        ProtocolFramePollError::FrameLengthExceedsBuffer {
            requested: 4,
            available: 3,
            report,
        } if report.fuel_consumed() > 0
    ));
}

#[test]
fn zero_frame_length_is_rejected_with_its_resource_report() {
    let (sandbox, component) = compiled(Fixture::ZeroLengthFrame);
    let state = state_with_limit(b"old", 8);
    let mut input = buffer(b"unread");

    let error = sandbox
        .poll_component_frame(&component, budget(), &state, &mut input)
        .unwrap_err();

    assert!(matches!(
        error,
        ProtocolFramePollError::Invocation(ProtocolComponentInvocationError::InvalidOutput {
            source: ComponentOutputError::ZeroFrameLength,
            report,
        }) if report.fuel_consumed() > 0
    ));
    assert_eq!(input.as_bytes(), b"unread");
}

#[test]
fn fuel_exhaustion_and_sandbox_shutdown_complete_before_a_long_tick() {
    let sandbox = WasmSandbox::new(Duration::from_secs(60), nonzero_usize(1 << 20)).unwrap();
    let component = admit(&sandbox, Fixture::Infinite);
    with_watchdog(
        "fuel must interrupt framing and teardown must wake the ticker",
        move || {
            let state = state_with_limit(b"old", 8);
            let mut input = buffer(b"unread");
            let low_fuel = budget_with(NonZeroU64::new(1_000).unwrap(), Duration::from_secs(60));

            let error = sandbox
                .poll_component_frame(&component, low_fuel, &state, &mut input)
                .unwrap_err();

            assert!(matches!(
                error,
                ProtocolFramePollError::Invocation(ProtocolComponentInvocationError::Invocation(
                    InvocationError::FuelExhausted
                ))
            ));
            assert_eq!(input.as_bytes(), b"unread");
            drop(sandbox);
        },
    );
}

#[test]
fn epoch_deadline_interrupts_runaway_framing_with_abundant_fuel() {
    with_watchdog("the epoch ticker must interrupt runaway framing", || {
        let (sandbox, component) = compiled(Fixture::Infinite);
        let state = state_with_limit(b"old", 8);
        let mut input = buffer(b"unread");
        let short_deadline = budget_with(NonZeroU64::MAX, Duration::from_millis(10));

        let error = sandbox
            .poll_component_frame(&component, short_deadline, &state, &mut input)
            .unwrap_err();

        assert!(matches!(
            error,
            ProtocolFramePollError::Invocation(ProtocolComponentInvocationError::Invocation(
                InvocationError::DeadlineExceeded
            ))
        ));
        assert_eq!(input.as_bytes(), b"unread");
    });
}

#[test]
fn a_guest_trap_is_a_runtime_failure() {
    let (sandbox, component) = compiled(Fixture::Trap);
    let state = state_with_limit(b"old", 8);
    let mut input = buffer(b"unread");

    let error = sandbox
        .poll_component_frame(&component, budget(), &state, &mut input)
        .unwrap_err();

    assert!(matches!(
        error,
        ProtocolFramePollError::Invocation(ProtocolComponentInvocationError::Invocation(
            InvocationError::Runtime(_)
        ))
    ));
    assert_eq!(input.as_bytes(), b"unread");
}
