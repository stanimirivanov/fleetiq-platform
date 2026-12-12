use fleetiq_protocol_host::{FramePoll, FrameProcessingValidationError, StagedReply};
use fleetiq_protocol_sdk::{DecodedValue, ReplyRelease};
use fleetiq_protocol_wasm::{
    ComponentOutputError, ProtocolComponentInvocationError, ProtocolFramePollError,
    ProtocolFrameProcessingError, ProtocolSessionTurn, ProtocolSessionTurnBudgets,
    ProtocolSessionTurnError,
};

use super::fixture::{Fixture, budget, buffer, compiled, gate, state_with_limit};

#[test]
fn one_turn_preserves_frame_identity_and_ordered_effects_and_reports() {
    let (sandbox, component) = compiled(Fixture::OrderedEffects);
    let mut state = state_with_limit(b"old", 8);
    let mut input = buffer(b"abcde");
    let gate = gate();

    let mut direct_state = state_with_limit(b"old", 8);
    let polled = sandbox
        .poll_component_frame(&component, budget(), &direct_state, &mut buffer(b"abcde"))
        .unwrap();
    let (FramePoll::Frame(direct_frame), expected_framing_report) = polled.into_parts() else {
        panic!("the state length should identify a complete frame");
    };
    let expected_processing_report = sandbox
        .process_component_frame(
            &component,
            budget(),
            &gate,
            &mut direct_state,
            &direct_frame,
        )
        .unwrap()
        .report();

    let turn = sandbox
        .run_component_session_turn(&component, budgets(), &gate, &mut state, &mut input)
        .unwrap();

    assert_eq!(turn.framing_report(), expected_framing_report);
    let ProtocolSessionTurn::Processed(processed) = turn else {
        panic!("the state length should identify a complete frame");
    };
    assert_eq!(processed.frame().as_bytes(), b"abc");
    assert_eq!(processed.package(), component.package());
    assert_eq!(processed.artifact_digest(), component.artifact_digest());
    assert_eq!(processed.framing_report(), expected_framing_report);
    assert_eq!(processed.processing_report(), expected_processing_report);
    assert_eq!(state.as_bytes(), b"next");
    assert_eq!(input.as_bytes(), b"de");
    let debug = format!("{processed:?}");
    assert!(!debug.contains("abc"));

    let (frame, package, digest, output, framing_report, processing_report) =
        processed.into_parts();
    assert_eq!(frame.as_bytes(), b"abc");
    assert_eq!(&package, component.package());
    assert_eq!(digest, component.artifact_digest());
    assert_eq!(framing_report, expected_framing_report);
    assert_eq!(processing_report, expected_processing_report);
    assert!(framing_report.fuel_consumed() > 0);
    assert!(processing_report.fuel_consumed() > 0);
    assert_ne!(framing_report, processing_report);

    let readings = output
        .decoded_outputs()
        .iter()
        .map(|reading| (reading.signal_id().as_str(), reading.value()))
        .collect::<Vec<_>>();
    assert_eq!(
        readings,
        [
            ("frame", &DecodedValue::Text("abc".into())),
            ("state", &DecodedValue::Text("old".into())),
        ]
    );

    let [
        StagedReply::AwaitingDurableAcceptance(deferred),
        StagedReply::Ready(ready),
    ] = output.staged_replies()
    else {
        panic!("the deferred reply should precede the processing-ready reply");
    };
    let (bytes, release) = deferred.clone().into_proposal().into_parts();
    assert_eq!(&*bytes, b"commit");
    assert_eq!(release, ReplyRelease::AfterDurableAcceptance);
    assert_eq!(ready.as_bytes(), b"ready");
}

#[test]
fn each_framing_and_processing_invocation_starts_with_fresh_guest_state() {
    let (sandbox, component) = compiled(Fixture::StatefulFrame);
    let mut state = state_with_limit(b"old", 8);
    let mut input = buffer(b"ab");

    for expected in [b"a", b"b"] {
        let turn = sandbox
            .run_component_session_turn(&component, budgets(), &gate(), &mut state, &mut input)
            .unwrap();

        let ProtocolSessionTurn::Processed(processed) = turn else {
            panic!("each fresh guest should consume one byte");
        };
        assert_eq!(processed.frame().as_bytes(), expected);
        assert_eq!(processed.output().decoded_outputs(), []);
        assert_eq!(processed.output().staged_replies(), []);
    }
    assert_eq!(state.as_bytes(), b"old");
    assert_eq!(input.as_bytes(), b"");
}

#[test]
fn incomplete_input_ends_the_turn_without_processing_or_mutation() {
    let (sandbox, component) = compiled(Fixture::NeedMoreData);
    let mut state = state_with_limit(b"old", 8);
    let mut input = buffer(b"fragment");

    let turn = sandbox
        .run_component_session_turn(&component, budgets(), &gate(), &mut state, &mut input)
        .unwrap();

    assert!(matches!(
        turn,
        ProtocolSessionTurn::NeedMoreData { framing_report }
            if framing_report.fuel_consumed() > 0
    ));
    assert_eq!(state.as_bytes(), b"old");
    assert_eq!(input.as_bytes(), b"fragment");
}

#[test]
fn framing_failure_preserves_state_and_unread_input() {
    let (sandbox, component) = compiled(Fixture::PackageRejection);
    let mut state = state_with_limit(b"old", 8);
    let mut input = buffer(b"frame");

    let error = sandbox
        .run_component_session_turn(&component, budgets(), &gate(), &mut state, &mut input)
        .unwrap_err();

    assert!(matches!(
        error,
        ProtocolSessionTurnError::Framing(ProtocolFramePollError::Invocation(
            ProtocolComponentInvocationError::PackageRejected { code: 42, report }
        )) if report.fuel_consumed() > 0
    ));
    assert_eq!(state.as_bytes(), b"old");
    assert_eq!(input.as_bytes(), b"frame");
}

#[test]
fn processing_rejection_returns_the_consumed_frame_and_preserves_state() {
    let (sandbox, component) = compiled(Fixture::FrameThenReject);
    let mut state = state_with_limit(b"old", 8);
    let mut input = buffer(b"abcdtail");

    let error = sandbox
        .run_component_session_turn(&component, budgets(), &gate(), &mut state, &mut input)
        .unwrap_err();

    assert!(matches!(
        error,
        ProtocolSessionTurnError::Processing {
            source: ProtocolFrameProcessingError::Invocation(
                ProtocolComponentInvocationError::PackageRejected { code: 42, report }
            ),
            ref frame,
            framing_report,
        } if frame.as_bytes() == b"abcd"
            && framing_report.fuel_consumed() > 0
            && report.fuel_consumed() > 0
    ));
    assert_eq!(state.as_bytes(), b"old");
    assert_eq!(input.as_bytes(), b"tail");
}

#[test]
fn host_validation_failure_returns_frame_and_does_not_apply_state() {
    let (sandbox, component) = compiled(Fixture::OrderedEffects);
    let mut state = state_with_limit(b"old", 3);
    let mut input = buffer(b"abcnext");

    let error = sandbox
        .run_component_session_turn(&component, budgets(), &gate(), &mut state, &mut input)
        .unwrap_err();

    assert!(matches!(
        error,
        ProtocolSessionTurnError::Processing {
            source: ProtocolFrameProcessingError::Validation {
                source: FrameProcessingValidationError::SessionStateLimitExceeded {
                    limit: 3,
                    attempted: 4,
                },
                report,
            },
            ref frame,
            framing_report,
        } if frame.as_bytes() == b"abc"
            && framing_report.fuel_consumed() > 0
            && report.fuel_consumed() > 0
    ));
    assert_eq!(state.as_bytes(), b"old");
    assert_eq!(input.as_bytes(), b"next");
}

#[test]
fn invalid_guest_output_returns_only_the_frame_and_reports() {
    let (sandbox, component) = compiled(Fixture::OrderedEffects);
    let mut state = state_with_limit(b"old", 8);
    let mut input = buffer(b"!badnext");

    let error = sandbox
        .run_component_session_turn(&component, budgets(), &gate(), &mut state, &mut input)
        .unwrap_err();

    assert!(matches!(
        error,
        ProtocolSessionTurnError::Processing {
            source: ProtocolFrameProcessingError::Invocation(
                ProtocolComponentInvocationError::InvalidOutput {
                    source: ComponentOutputError::InvalidDecimal { output_index: 1 },
                    report,
                }
            ),
            frame,
            framing_report,
        } if frame.as_bytes() == b"!ba"
            && framing_report.fuel_consumed() > 0
            && report.fuel_consumed() > 0
    ));
    assert_eq!(state.as_bytes(), b"old");
    assert_eq!(input.as_bytes(), b"dnext");
}

fn budgets() -> ProtocolSessionTurnBudgets {
    ProtocolSessionTurnBudgets::new(budget(), budget())
}
