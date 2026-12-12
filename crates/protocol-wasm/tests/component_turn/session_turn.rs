use std::error::Error;

use fleetiq_domain::IdentifierError;
use fleetiq_protocol_host::{FramePoll, FrameProcessingValidationError, StagedReply};
use fleetiq_protocol_sdk::{
    DecodedMeasurementError, DecodedOutput, DecodedValue, ObservationQuality, ProposedReplyError,
    ReplyRelease, UnitId, UnixTimeMillis,
};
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

    assert_ordered_readings(output.decoded_outputs());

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
    assert_eq!(
        input.as_bytes(),
        b"de",
        "successful session turn should consume exactly one frame"
    );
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

    assert!(
        error
            .source()
            .is_some_and(|source| source.is::<ProtocolFramePollError>())
    );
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

    assert!(
        error
            .source()
            .is_some_and(|source| source.is::<ProtocolFrameProcessingError>())
    );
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
fn invalid_guest_outputs_return_only_the_frame_and_reports() {
    let (sandbox, component) = compiled(Fixture::OrderedEffects);
    let cases = [
        (
            b"!sample",
            ComponentOutputError::InvalidDecimal { output_index: 1 },
        ),
        (
            b"Esample",
            ComponentOutputError::InvalidEndpointId {
                output_index: 1,
                source: IdentifierError::SurroundingWhitespace,
            },
        ),
        (
            b"Ssample",
            ComponentOutputError::InvalidSignalId {
                output_index: 1,
                source: IdentifierError::SurroundingWhitespace,
            },
        ),
        (
            b"Usample",
            ComponentOutputError::InvalidMeasurement {
                output_index: 1,
                source: DecodedMeasurementError::UnitRequiresNumericValue,
            },
        ),
        (
            b"Rsample",
            ComponentOutputError::InvalidReply {
                reply_index: 1,
                source: ProposedReplyError::Empty,
            },
        ),
    ];
    let gate = gate();

    for (expected_frame, expected_error) in cases {
        let mut state = state_with_limit(b"private", 8);
        let mut input = buffer(expected_frame);
        input.push(b"tail").unwrap();

        let error = sandbox
            .run_component_session_turn(&component, budgets(), &gate, &mut state, &mut input)
            .expect_err("an invalid guest effect must reject the entire batch");

        assert!(!error.to_string().contains("private"));
        let ProtocolSessionTurnError::Processing {
            source:
                ProtocolFrameProcessingError::Invocation(
                    ProtocolComponentInvocationError::InvalidOutput { source, report },
                ),
            frame,
            framing_report,
        } = error
        else {
            panic!("expected invalid guest output for {expected_error:?}, got {error:?}");
        };
        assert_eq!(source, expected_error);
        assert!(framing_report.fuel_consumed() > 0);
        assert!(report.fuel_consumed() > 0);
        assert_eq!(frame.as_bytes(), expected_frame);
        assert_eq!(state.as_bytes(), b"private");
        assert_eq!(input.as_bytes(), b"tail");
    }
}

fn assert_ordered_readings(outputs: &[DecodedOutput]) {
    let readings = outputs
        .iter()
        .map(|reading| {
            (
                reading.endpoint_id().as_str(),
                reading.signal_id().as_str(),
                reading.value(),
                reading.source_unit().map(UnitId::as_str),
                reading.quality(),
                reading.device_recorded_at().map(UnixTimeMillis::get),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        readings,
        [
            (
                "main",
                "frame",
                &DecodedValue::Text("abc".into()),
                None,
                ObservationQuality::Good,
                None,
            ),
            (
                "main",
                "state",
                &DecodedValue::Text("old".into()),
                None,
                ObservationQuality::Good,
                None,
            ),
            (
                "main",
                "enabled",
                &DecodedValue::Boolean(true),
                None,
                ObservationQuality::Good,
                None,
            ),
            (
                "main",
                "voltage",
                &DecodedValue::Decimal("67.250".parse().unwrap()),
                Some("volt"),
                ObservationQuality::Uncertain,
                Some(1_725_000_000_000),
            ),
            (
                "main",
                "speed",
                &DecodedValue::Integer(1_720),
                Some("revolutions-per-minute"),
                ObservationQuality::Good,
                None,
            ),
        ]
    );
}

fn budgets() -> ProtocolSessionTurnBudgets {
    ProtocolSessionTurnBudgets::new(budget(), budget())
}
