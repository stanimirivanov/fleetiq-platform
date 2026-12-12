use fleetiq_protocol_host::FrameProcessingValidationError;
use fleetiq_protocol_wasm::{
    InvocationError, ProtocolComponentInvocationError, ProtocolFramePollError,
    ProtocolFrameProcessingError,
};

use super::fixture::{Fixture, budget, buffer, compiled, frame, gate, sandbox, state_with_limit};

#[test]
fn valid_component_output_is_applied_to_the_same_session_state() {
    let (sandbox, component) = compiled(Fixture::ReplaceState);
    let mut state = state_with_limit(b"old", 8);
    let frame = frame(b"frame");

    let processed = sandbox
        .process_component_frame(&component, budget(), &gate(), &mut state, &frame)
        .unwrap();

    assert_eq!(state.as_bytes(), b"next");
    assert_eq!(processed.output().decoded_outputs().len(), 0);
    assert_eq!(processed.output().staged_replies().len(), 0);
    assert!(processed.report().fuel_consumed() > 0);
    assert_eq!(processed.package(), component.package());
    assert_eq!(processed.artifact_digest(), component.artifact_digest());
    let (package, digest, output, report) = processed.into_parts();
    assert_eq!(&package, component.package());
    assert_eq!(digest, component.artifact_digest());
    assert_eq!(output.decoded_outputs().len(), 0);
    assert!(report.fuel_consumed() > 0);
}

#[test]
fn host_validation_failure_preserves_state_and_reports_invocation_usage() {
    let (sandbox, component) = compiled(Fixture::ReplaceState);
    let mut state = state_with_limit(b"old", 3);
    let frame = frame(b"frame");

    let error = sandbox
        .process_component_frame(&component, budget(), &gate(), &mut state, &frame)
        .unwrap_err();

    assert_eq!(state.as_bytes(), b"old");
    assert!(matches!(
        error,
        ProtocolFrameProcessingError::Validation {
            source: FrameProcessingValidationError::SessionStateLimitExceeded {
                limit: 3,
                attempted: 4,
            },
            report,
        } if report.fuel_consumed() > 0
    ));
}

#[test]
fn package_rejection_preserves_state_and_bypasses_the_host_gate() {
    let (sandbox, component) = compiled(Fixture::PackageRejection);
    let mut state = state_with_limit(b"old", 8);
    let frame = frame(b"frame");

    let error = sandbox
        .process_component_frame(&component, budget(), &gate(), &mut state, &frame)
        .unwrap_err();

    assert_eq!(state.as_bytes(), b"old");
    assert!(matches!(
        error,
        ProtocolFrameProcessingError::Invocation(
            ProtocolComponentInvocationError::PackageRejected {
                code: 42,
                report,
            }
        ) if report.fuel_consumed() > 0
    ));
}

#[test]
fn foreign_sandboxes_reject_components_without_consuming_input_or_changing_state() {
    let (_owner, component) = compiled(Fixture::StatefulFrame);
    let foreign = sandbox();
    let mut state = state_with_limit(b"old", 8);
    let mut input = buffer(b"unread");
    let frame = frame(b"frame");

    let framing_error = foreign
        .poll_component_frame(&component, budget(), &state, &mut input)
        .unwrap_err();
    let processing_error = foreign
        .process_component_frame(&component, budget(), &gate(), &mut state, &frame)
        .unwrap_err();

    assert!(matches!(
        framing_error,
        ProtocolFramePollError::Invocation(ProtocolComponentInvocationError::Invocation(
            InvocationError::Runtime(_)
        ))
    ));
    assert!(matches!(
        processing_error,
        ProtocolFrameProcessingError::Invocation(ProtocolComponentInvocationError::Invocation(
            InvocationError::Runtime(_)
        ))
    ));
    assert_eq!(input.as_bytes(), b"unread");
    assert_eq!(state.as_bytes(), b"old");
}
