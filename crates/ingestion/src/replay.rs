//! Durable decoding policy and ports, independent of sockets and Wasmtime.

mod worker;

use crate::{DecodedObservationBatch, PendingAcceptedMessage, ProtocolAdmissionWorld};
use fleetiq_protocol_sdk::DecodedOutput;
use fleetiq_telemetry::{AcceptedMessage, ProtocolArtifactDigest};
use std::{error::Error, fmt, future::Future};
pub use worker::{ReplayExecutor, ReplayFailure, ReplayTick, ReplayWorker};

/// Maximum complete framed input for replay policy version 1.
pub const REPLAY_FRAME_LIMIT: usize = 65_536;
/// Maximum explicit protocol state for replay policy version 1.
pub const REPLAY_STATE_LIMIT: usize = 16_384;
/// Maximum decoded outputs for replay policy version 1.
pub const REPLAY_OUTPUT_LIMIT: usize = 1200;
const _: () = assert!(REPLAY_OUTPUT_LIMIT <= u32::MAX as usize);
/// Durable execution policy: fixed limits and deterministic wire interpretation.
pub const REPLAY_POLICY: i32 = 1;

/// Host-owned execution and session context of a replay input.
#[derive(Clone, Eq, PartialEq)]
pub struct ReplayContext {
    /// Opaque host-generated session key; never a device identifier or credential.
    pub session: String,
    /// One-based turn number; no successor may enqueue before completion.
    pub sequence: u32,
    /// Exact immutable component content, never a latest-version lookup.
    pub digest: ProtocolArtifactDigest,
    /// Exact admitted WIT world.
    pub world: ProtocolAdmissionWorld,
    /// Pinned host policy and dependency graph, independent of package identity.
    pub execution: [u8; 32],
    /// Checkpoint before this frame, copied durably for deterministic replay.
    pub pre_state: Vec<u8>,
}

impl ReplayContext {
    fn validate(&self, frame_len: usize) -> Result<(), InvalidReplay> {
        if frame_len == 0 {
            return Err(InvalidReplay);
        }
        self.validate_persisted(frame_len)
    }

    fn validate_persisted(&self, frame_len: usize) -> Result<(), InvalidReplay> {
        if self.execution != fleetiq_protocol_sdk::replay_wire::replay_fingerprint()
            || self.session.is_empty()
            || self.session.len() > 128
            || !self
                .session
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || self.sequence == 0
            || frame_len > REPLAY_FRAME_LIMIT
            || self.pre_state.len() > REPLAY_STATE_LIMIT
            || (self.sequence == 1 && !self.pre_state.is_empty())
        {
            return Err(InvalidReplay);
        }
        Ok(())
    }
}

impl fmt::Debug for ReplayContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplayContext")
            .field("sequence", &self.sequence)
            .finish_non_exhaustive()
    }
}

/// One complete frame and execution context awaiting atomic replay enqueue.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingReplayWork {
    /// Complete framed candidate from trusted host context.
    pub message: PendingAcceptedMessage,
    /// Context to persist together with the frame.
    pub context: ReplayContext,
}

impl PendingReplayWork {
    /// Validates bounded replay input for enqueue, including a nonempty frame.
    ///
    /// # Errors
    ///
    /// Rejects invalid execution identity, session, sequence, state or frame size.
    pub fn validate(&self) -> Result<(), InvalidReplay> {
        self.context.validate(self.message.payload().len())
    }

    /// Checks the exact frame contents and immutable execution context.
    pub fn matches(&self, accepted: &ReplayWork) -> bool {
        self.context == accepted.context && self.message.has_same_content_as(&accepted.message)
    }
}

/// One durably accepted replay input, including its immutable execution context.
#[derive(Clone, Eq, PartialEq)]
pub struct ReplayWork {
    message: AcceptedMessage,
    context: ReplayContext,
}

impl ReplayWork {
    /// Creates replay work after an exact durable enqueue or from persisted evidence.
    ///
    /// The repository must establish that both parts describe the same durable
    /// replay record before calling this constructor. Historical empty frames
    /// remain reconstructible for fenced quarantine.
    ///
    /// # Errors
    ///
    /// Rejects invalid execution identity, session, sequence, state or an oversized frame.
    pub fn from_durable(
        message: AcceptedMessage,
        context: ReplayContext,
    ) -> Result<Self, InvalidReplay> {
        context.validate_persisted(message.payload().len())?;
        Ok(Self { message, context })
    }

    /// Returns the exact accepted frame and its host-owned provenance.
    pub const fn message(&self) -> &AcceptedMessage {
        &self.message
    }

    /// Returns the immutable execution and session context recorded with the frame.
    pub const fn context(&self) -> &ReplayContext {
        &self.context
    }

    /// Validates executable replay input, including a nonempty frame.
    ///
    /// # Errors
    ///
    /// Rejects invalid execution identity, session, sequence, state or frame size.
    pub fn validate(&self) -> Result<(), InvalidReplay> {
        self.context.validate(self.message.payload().len())
    }

    fn has_executable_frame_length(&self) -> bool {
        (1..=REPLAY_FRAME_LIMIT).contains(&self.message.payload().len())
    }
}

impl fmt::Debug for ReplayWork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplayWork")
            .field("message", &self.message.id())
            .field("sequence", &self.context.sequence)
            .finish_non_exhaustive()
    }
}

/// Fenced lease. Its generation must still own an unexpired claim at commit.
#[derive(Clone, Debug)]
pub struct ReplayLease {
    /// Immutable input read from durable storage.
    pub work: ReplayWork,
    /// Strictly increasing database-owned claim generation.
    pub generation: i64,
}

/// Validated output and successor state; deliberately contains no replies.
pub struct ReplayEffects {
    /// Ordered source outputs, before trusted provenance assembly.
    pub outputs: Vec<DecodedOutput>,
    /// Complete checkpoint after successful host validation.
    pub state: Vec<u8>,
}

impl fmt::Debug for ReplayEffects {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReplayEffects")
            .field("output_count", &self.outputs.len())
            .field("state_len", &self.state.len())
            .finish_non_exhaustive()
    }
}

impl ReplayEffects {
    /// Assembles trusted provenance and enforces execution-policy bounds.
    ///
    /// # Errors
    ///
    /// Rejects invalid input or excess effects.
    ///
    /// A pending enqueue candidate cannot supply accepted provenance.
    ///
    /// ```compile_fail
    /// use fleetiq_ingestion::{PendingReplayWork, ReplayEffects};
    ///
    /// fn assemble_pending(effects: ReplayEffects, pending: &PendingReplayWork) {
    ///     effects.batch(pending).unwrap();
    /// }
    /// ```
    pub fn batch(
        self,
        work: &ReplayWork,
    ) -> Result<(DecodedObservationBatch, Vec<u8>), InvalidReplay> {
        work.validate()?;
        if self.state.len() > REPLAY_STATE_LIMIT {
            return Err(InvalidReplay);
        }
        let outputs = ValidatedReplayOutputs::new(self.outputs)?;
        Ok((
            DecodedObservationBatch::from_replay_outputs(work.message(), outputs),
            self.state,
        ))
    }
}

// The output bound guarantees each position fits the replay identity's u32.
pub(crate) struct ValidatedReplayOutputs(Vec<DecodedOutput>);

impl ValidatedReplayOutputs {
    pub(crate) fn new(outputs: Vec<DecodedOutput>) -> Result<Self, InvalidReplay> {
        if outputs.len() > REPLAY_OUTPUT_LIMIT {
            return Err(InvalidReplay);
        }
        Ok(Self(outputs))
    }

    pub(crate) fn into_indexed(self) -> impl Iterator<Item = (u32, DecodedOutput)> {
        (0..).zip(self.0)
    }
}

/// Invalid bounded replay contract, without payload-controlled diagnostics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidReplay;

impl fmt::Display for InvalidReplay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid replay contract")
    }
}

impl Error for InvalidReplay {}

/// Consumer-owned durable queue and atomic completion boundary.
pub trait ReplayRepository: Send + Sync {
    /// Storage or invariant failure.
    type Error: Error + Send + Sync + 'static;
    /// Atomically accepts a frame and its replay context; exact retries succeed.
    /// # Errors
    /// Returns storage or invariant failure; absence means a conflicting or
    /// unavailable session/input. Successful evidence must describe the exact
    /// immutable candidate and may be returned only after durable acceptance.
    fn enqueue(
        &self,
        work: &PendingReplayWork,
    ) -> impl Future<Output = Result<Option<ReplayWork>, Self::Error>> + Send;
    /// Claims one eligible turn for 30 seconds, at most three attempts.
    /// # Errors
    /// Returns storage/reconstruction failure. Expired exhausted work is quarantined.
    fn claim(&self) -> impl Future<Output = Result<Option<ReplayLease>, Self::Error>> + Send;
    /// Commits the complete batch, checkpoint and completion atomically.
    /// # Errors
    /// Returns storage/collision failure. False means stale/expired ownership.
    fn complete(
        &self,
        lease: &ReplayLease,
        batch: &DecodedObservationBatch,
        state: &[u8],
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send;
    /// Quarantines a protocol rejection without advancing the session.
    /// # Errors
    /// Returns storage failure; false means the lease no longer owns the turn.
    fn poison(&self, lease: &ReplayLease)
    -> impl Future<Output = Result<bool, Self::Error>> + Send;
    /// Completes with the measured executor interval when available.
    /// Adapters without timing storage keep the same completion semantics.
    /// # Errors
    /// Reports the same storage and collision errors as [`Self::complete`].
    fn complete_measured(
        &self,
        lease: &ReplayLease,
        batch: &DecodedObservationBatch,
        state: &[u8],
        _elapsed: Option<std::time::Duration>,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send {
        self.complete(lease, batch, state)
    }
    /// Quarantines with the measured executor interval when available.
    /// # Errors
    /// Reports the same storage errors as [`Self::poison`].
    fn poison_measured(
        &self,
        lease: &ReplayLease,
        _elapsed: Option<std::time::Duration>,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send {
        self.poison(lease)
    }
}

#[cfg(test)]
mod tests;
