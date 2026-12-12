//! Shared policy for bounded policy-1 live and replay turns.
use crate::{
    ComponentAdmissionPolicy, InvocationBudget, ProtocolSessionTurnBudgets,
    ReplayExecutionError::{self, Rejected, Unavailable},
    worker_policy::ARTIFACT_BYTES,
};
use fleetiq_protocol_host::{
    FrameProcessingGate, FrameProcessingLimits, SessionInputBuffer, SessionState,
};
use fleetiq_protocol_sdk::{SessionStateAction, replay_wire::replay_fingerprint};
use fleetiq_telemetry::{ProtocolPackageId, ProtocolPackageRef, ProtocolPackageVersion};
use std::{
    num::{NonZeroU64, NonZeroUsize},
    time::Duration,
};

pub(super) const VERSION: u32 = 1;
const INPUT_BYTES: NonZeroUsize = NonZeroUsize::new(65536).unwrap();
const STATE_BYTES: NonZeroUsize = NonZeroUsize::new(16384).unwrap();
pub(super) const IDENTITY_INPUT_BYTES: NonZeroUsize =
    NonZeroUsize::new(INPUT_BYTES.get() + STATE_BYTES.get()).unwrap();

pub(super) fn validate_request(
    execution: [u8; 32],
    policy: u32,
    artifact: &[u8],
    input: &[u8],
    state: &[u8],
) -> Result<(), ReplayExecutionError> {
    if execution != replay_fingerprint() {
        return Err(Unavailable);
    }
    if policy != VERSION
        || artifact.is_empty()
        || artifact.len() > ARTIFACT_BYTES.get()
        || input.len() > INPUT_BYTES.get()
        || state.len() > STATE_BYTES.get()
    {
        return Err(Rejected);
    }
    Ok(())
}

pub(super) const fn admission_policy() -> ComponentAdmissionPolicy {
    ComponentAdmissionPolicy::new(ARTIFACT_BYTES)
}

pub(super) fn package(
    id: String,
    version: String,
) -> Result<ProtocolPackageRef, ReplayExecutionError> {
    Ok(ProtocolPackageRef::new(
        ProtocolPackageId::new(id).map_err(|_| Rejected)?,
        ProtocolPackageVersion::new(version).map_err(|_| Rejected)?,
    ))
}

pub(super) fn invocation_budget() -> Result<InvocationBudget, ReplayExecutionError> {
    InvocationBudget::new(
        const { NonZeroU64::new(50_000_000).unwrap() },
        Duration::from_secs(5),
        const { NonZeroUsize::new(16 * 1024 * 1024).unwrap() },
        const { NonZeroUsize::new(1000).unwrap() },
    )
    .map_err(|_| Rejected)
}

pub(super) struct TurnInputs {
    pub(super) budgets: ProtocolSessionTurnBudgets,
    pub(super) gate: FrameProcessingGate,
    pub(super) input: SessionInputBuffer,
    pub(super) state: SessionState,
}

impl TurnInputs {
    pub(super) fn new(unread: &[u8], pre_state: Vec<u8>) -> Result<Self, ReplayExecutionError> {
        let mut state = SessionState::new(STATE_BYTES);
        state
            .update::<()>(|_| Ok(SessionStateAction::Replace(pre_state.into_boxed_slice())))
            .map_err(|_| Rejected)?;
        let mut input = SessionInputBuffer::new(INPUT_BYTES);
        input.push(unread).map_err(|_| Rejected)?;
        let gate = FrameProcessingGate::new(FrameProcessingLimits::new(
            const { NonZeroUsize::new(1200).unwrap() },
            const { NonZeroUsize::new(16).unwrap() },
            const { NonZeroUsize::new(4096).unwrap() },
            STATE_BYTES,
        ));
        let budget = invocation_budget()?;
        Ok(Self {
            budgets: ProtocolSessionTurnBudgets::new(budget, budget),
            gate,
            input,
            state,
        })
    }
}
