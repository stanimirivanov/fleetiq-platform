//! Live-child execution. Recovery retains its separate reply-free envelope.
use crate::{
    ProtocolComponentInvocationError, ProtocolFrameProcessingError, ProtocolSessionTurn,
    ProtocolSessionTurnError, ReplayExecutionError, WasmSandbox,
    worker::{self, TurnInputs},
};
use fleetiq_protocol_host::StagedReply;
use fleetiq_protocol_sdk::{
    FramingInput, ReplyRelease,
    live_wire::{LiveDisposition, LiveReply, LiveRequest, LiveResponse, LiveTurn},
    replay_wire::ReplayOutput,
};

/// Frames and processes one prefix with the admitted identity-v1 component.
/// # Errors
/// Rejects limits, identity, admission or execution failures without guest text.
/// Incomplete framing returns no identity, state, output or reply proposals.
pub fn live_turn(request: LiveRequest) -> Result<LiveResponse, ReplayExecutionError> {
    match classify_live_turn(request)? {
        LiveDisposition::Processed(response) => Ok(response),
        LiveDisposition::PackageRejected { .. } => Err(ReplayExecutionError::Rejected),
    }
}

/// Distinguish an explicit package rejection from a failed execution.
/// # Errors
/// Returns the same failures as [`live_turn`] except for complete, stateless
/// processing rejections with no identity proposal.
pub fn classify_live_turn(request: LiveRequest) -> Result<LiveDisposition, ReplayExecutionError> {
    use ReplayExecutionError::{Rejected, Unavailable};
    worker::validate_request(
        request.execution,
        request.policy,
        &request.artifact,
        &request.unread,
        &request.state,
    )?;
    if request.unread.is_empty() || (request.identify && !request.state.is_empty()) {
        return Err(Rejected);
    }

    let package = worker::package(request.package_id, request.package_version)?;
    let sandbox = WasmSandbox::for_worker().map_err(|_| Unavailable)?;
    let component = sandbox
        .admit_identity_protocol_component(package, &request.artifact, worker::admission_policy())
        .map_err(|_| Rejected)?;
    let stateless = !request.identify && request.state.is_empty();
    let TurnInputs {
        budgets,
        gate,
        mut input,
        mut state,
    } = TurnInputs::new(&request.unread, request.state)?;
    let result = match sandbox.run_component_session_turn(
        component.protocol(),
        budgets,
        &gate,
        &mut state,
        &mut input,
    ) {
        Ok(turn) => turn,
        Err(ProtocolSessionTurnError::Processing {
            source:
                ProtocolFrameProcessingError::Invocation(
                    ProtocolComponentInvocationError::PackageRejected { code, .. },
                ),
            frame,
            ..
        }) if stateless && frame.as_bytes() == request.unread => {
            return Ok(LiveDisposition::PackageRejected {
                execution: request.execution,
                consumed: frame.as_bytes().len(),
                code,
            });
        }
        Err(_) => return Err(Rejected),
    };
    let ProtocolSessionTurn::Processed(turn) = result else {
        return Ok(LiveDisposition::Processed(LiveResponse {
            execution: request.execution,
            turn: None,
        }));
    };
    let identity = if request.identify {
        // An identifying turn must start with an empty pre-state. The
        // session state now contains the processing proposal's successor.
        let (claim, _) = sandbox
            .identify_component_device(
                &component,
                worker::invocation_budget()?,
                FramingInput::new(turn.frame().as_bytes(), &[]),
                worker::IDENTITY_INPUT_BYTES,
            )
            .map_err(|_| Rejected)?;
        Some((claim.kind().to_owned(), claim.value().to_owned()))
    } else {
        None
    };
    let consumed = turn.frame().as_bytes().len();
    let (_, _, _, output, _, _) = turn.into_parts();
    let (outputs, replies) = output.into_parts();
    let outputs = outputs
        .iter()
        .map(ReplayOutput::try_from_output)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| Rejected)?;
    let replies = replies.into_iter().map(proposal).collect();
    Ok(LiveDisposition::Processed(LiveResponse {
        execution: request.execution,
        turn: Some(LiveTurn {
            consumed,
            identity,
            state: state.as_bytes().to_vec(),
            outputs,
            replies,
        }),
    }))
}

fn proposal(reply: StagedReply) -> LiveReply {
    match reply {
        StagedReply::Ready(reply) => LiveReply {
            bytes: reply.into_bytes().into_vec(),
            durable: false,
        },
        StagedReply::AwaitingDurableAcceptance(reply) => {
            let (bytes, release) = reply.into_proposal().into_parts();
            LiveReply {
                bytes: bytes.into_vec(),
                durable: release == ReplyRelease::AfterDurableAcceptance,
            }
        }
    }
}
