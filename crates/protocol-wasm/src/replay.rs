//! Isolated replay execution; transport replies are discarded here.
use crate::{
    ProtocolSessionTurn, WasmSandbox,
    worker::{self, TurnInputs},
    worker_policy::WorkerWorld,
};
use fleetiq_protocol_sdk::replay_wire::{ReplayOutput, ReplayRequest, ReplayResponse};

/// Executes one exact frame using bounded pre-state and import-free admission.
/// # Errors
/// Returns [`ReplayExecutionError::Rejected`] for unsupported input, framing,
/// admission, budgets or host validation; [`ReplayExecutionError::Unavailable`]
/// for an incompatible execution identity or host startup failure. No proposed
/// reply is returned or delivered.
pub fn replay_frame(request: ReplayRequest) -> Result<ReplayResponse, ReplayExecutionError> {
    use ReplayExecutionError::{Rejected, Unavailable};
    worker::validate_request(
        request.execution,
        request.policy,
        &request.artifact,
        &request.frame,
        &request.state,
    )?;
    let package = worker::package(request.package_id, request.package_version)?;
    let sandbox = WasmSandbox::for_worker().map_err(|_| Unavailable)?;
    let policy = worker::admission_policy();
    let component = match WorkerWorld::parse(&request.world).ok_or(Rejected)? {
        WorkerWorld::RuntimeV1 => sandbox
            .admit_protocol_component(package, &request.artifact, policy)
            .map_err(|_| Rejected)?,
        WorkerWorld::IdentityV1 => sandbox
            .admit_identity_protocol_component(package, &request.artifact, policy)
            .map_err(|_| Rejected)?
            .protocol()
            .clone(),
    };
    let TurnInputs {
        budgets,
        gate,
        mut input,
        mut state,
    } = TurnInputs::new(&request.frame, request.state)?;
    let ProtocolSessionTurn::Processed(turn) = sandbox
        .run_component_session_turn(&component, budgets, &gate, &mut state, &mut input)
        .map_err(|_| Rejected)?
    else {
        return Err(Rejected);
    };
    if !input.as_bytes().is_empty() || turn.frame().as_bytes() != request.frame {
        return Err(Rejected);
    }
    let outputs = turn
        .output()
        .decoded_outputs()
        .iter()
        .map(ReplayOutput::try_from_output)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| Rejected)?;
    // Ready and deferred replies die with `turn`; recovery has no socket handle.
    Ok(ReplayResponse {
        policy: worker::VERSION,
        execution: request.execution,
        state: state.as_bytes().to_vec(),
        outputs,
    })
}
/// Closed replay failure; guest diagnostic trees never cross IPC.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplayExecutionError {
    /// Input, admission, execution budget or validated output was rejected.
    Rejected,
    /// Host engine/ticker startup failed; retain the lease for a later attempt.
    Unavailable,
}
impl std::fmt::Display for ReplayExecutionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Rejected => "protocol replay rejected",
            Self::Unavailable => "protocol replay runtime unavailable",
        })
    }
}
impl std::error::Error for ReplayExecutionError {}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incompatible_runtime_is_retryable_before_parsing_guest_bytes() {
        let request = ReplayRequest {
            policy: 1,
            execution: [0; 32],
            package_id: String::new(),
            package_version: String::new(),
            world: String::new(),
            artifact: vec![],
            frame: vec![],
            state: vec![],
        };
        assert!(matches!(
            replay_frame(request),
            Err(ReplayExecutionError::Unavailable)
        ));
    }
}
