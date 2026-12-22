//! One validated live frame, one atomic enqueue, one originating delivery.
use crate::{
    DecodedObservationBatch, PendingReplayWork, REPLAY_OUTPUT_LIMIT, REPLAY_STATE_LIMIT,
    ReleasedFrameReply, ReplayEffects, ReplayRepository, ReplayWork,
    replay::ValidatedReplayOutputs, reply_settlement::PendingReplies,
};
use fleetiq_protocol_host::{
    FrameProcessingGate, FrameProcessingLimits, SessionState, StagedReply,
};
use fleetiq_protocol_sdk::{FrameProcessingOutput, ProposedReply, SessionStateAction};
use fleetiq_telemetry::AcceptedMessage;
use std::{error::Error, fmt, future::Future, num::NonZeroUsize};

/// A live checkpoint must fit the durable replay state budget.
pub(crate) const LIVE_STATE_LIMIT: NonZeroUsize = NonZeroUsize::new(REPLAY_STATE_LIMIT).unwrap();
/// The live turn and its replay must accept the same number of decoded outputs.
const LIVE_OUTPUT_LIMIT: NonZeroUsize = NonZeroUsize::new(REPLAY_OUTPUT_LIMIT).unwrap();
// Transport limits bound reply count and each write. The total budget further
// limits their combined bytes per turn. Replay never sees these replies.
const MAX_REPLY_COUNT: NonZeroUsize = NonZeroUsize::new(16).unwrap();
const MAX_REPLY_BYTES: NonZeroUsize = NonZeroUsize::new(4096).unwrap();
const MAX_TOTAL_REPLY_BYTES: NonZeroUsize = NonZeroUsize::new(16384).unwrap();

// Only this module can issue evidence once the exact work is durably enqueued.
pub(crate) struct ConfirmedEnqueue<'a>(&'a AcceptedMessage);

impl<'a> ConfirmedEnqueue<'a> {
    pub(crate) const fn into_message(self) -> &'a AcceptedMessage {
        self.0
    }
}

/// One originating delivery. Bind this capability to the current connection
/// generation and never redirect it to a replacement connection.
pub trait LiveFrameDelivery: Send {
    /// Failure or uncertainty on the originating transport.
    type Error: Error + Send + Sync + 'static;

    /// Sends one processing-ready reply before the first held reply.
    /// # Errors
    /// Failure stops acceptance before enqueue.
    fn send_leading(
        &mut self,
        bytes: &[u8],
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// Consumes this delivery once after exact durable enqueue, even if the
    /// ordered suffix is empty. The transaction has already ended.
    /// # Errors
    /// Failure cannot roll back acceptance or authorize redelivery elsewhere.
    fn on_confirmed(
        self,
        message: &AcceptedMessage,
        held: Vec<ReleasedFrameReply>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

// Even an empty suffix binds the callback to the candidate tenant and ID.
struct BoundDelivery<D> {
    transport: D,
    held: PendingReplies<StagedReply>,
}

impl<D: LiveFrameDelivery> BoundDelivery<D> {
    async fn confirm<S>(
        self,
        receipt: ConfirmedEnqueue<'_>,
    ) -> Result<(), LiveAcceptanceError<S, D::Error>> {
        let message = receipt.0;
        let held = self
            .held
            .release_held(receipt)
            .map_err(|_| LiveAcceptanceError::Rejected)?;
        self.transport
            .on_confirmed(message, held)
            .await
            .map_err(LiveAcceptanceError::CommittedDelivery)
    }
}

/// Durable input and validated effects for optional live fenced completion.
#[derive(Debug)]
pub struct AcceptedLiveFrame {
    /// Exact work returned by the queue.
    pub work: ReplayWork,
    /// Ordered outputs attributed to the accepted message.
    pub batch: DecodedObservationBatch,
    /// Proposed checkpoint. Advance only after successful fenced completion.
    pub successor: SessionState,
}

/// Failure classified by the last observed durability boundary.
pub enum LiveAcceptanceError<S, D> {
    /// Invalid proposal, conflicting work, or unconfirmed evidence.
    Rejected,
    /// Leading reply failed before enqueue.
    LeadingDelivery(D),
    /// Enqueue failed or its commit outcome is unknown.
    Storage(S),
    /// The exact work is durable but delivery failed or is uncertain.
    CommittedDelivery(D),
}

impl<S, D> fmt::Display for LiveAcceptanceError<S, D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Rejected => "live frame rejected",
            Self::LeadingDelivery(_) => "leading delivery failed before enqueue",
            Self::Storage(_) => "live frame enqueue not confirmed",
            Self::CommittedDelivery(_) => "live frame committed but delivery uncertain",
        })
    }
}

impl<S, D> fmt::Debug for LiveAcceptanceError<S, D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl<S: Error + 'static, D: Error + 'static> Error for LiveAcceptanceError<S, D> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Rejected => None,
            Self::Storage(e) => Some(e),
            Self::LeadingDelivery(e) | Self::CommittedDelivery(e) => Some(e),
        }
    }
}

/// Validates all proposals for an admitted, host-identified frame before any
/// effect. Only a processing-ready prefix may leave before atomic enqueue.
/// Dropping the future abandons this delivery. Work may already be durable.
///
/// # Errors
/// Returns the failed stage. Only exact immutable frame and replay evidence
/// authorizes the confirmation callback. Historical recovery has no delivery.
pub async fn accept_live_frame<R: ReplayRepository, D: LiveFrameDelivery>(
    repository: &R,
    work: PendingReplayWork,
    effects: ReplayEffects,
    replies: Vec<ProposedReply>,
    delivery: D,
) -> Result<AcceptedLiveFrame, LiveAcceptanceError<R::Error, D::Error>> {
    let ReplayEffects { outputs, state } = effects;
    let mut successor = SessionState::new(LIVE_STATE_LIMIT);
    let validated = FrameProcessingGate::new(FrameProcessingLimits::new(
        LIVE_OUTPUT_LIMIT,
        MAX_REPLY_COUNT,
        MAX_REPLY_BYTES,
        MAX_TOTAL_REPLY_BYTES,
    ))
    .apply(
        &mut successor,
        FrameProcessingOutput::new(
            outputs,
            SessionStateAction::Replace(state.into_boxed_slice()),
            replies,
        ),
    )
    .map_err(|_| LiveAcceptanceError::Rejected)?;
    let (outputs, replies) = validated.into_parts();
    work.validate().map_err(|_| LiveAcceptanceError::Rejected)?;
    let outputs =
        ValidatedReplayOutputs::new(outputs).map_err(|_| LiveAcceptanceError::Rejected)?;

    // A ready reply after a durability-gated reply must wait in package order.
    let mut leading_replies = Vec::new();
    let mut held_replies = Vec::new();
    for reply in replies {
        match reply {
            StagedReply::Ready(reply) if held_replies.is_empty() => leading_replies.push(reply),
            reply => held_replies.push(reply),
        }
    }
    let mut bound = BoundDelivery {
        transport: delivery,
        held: PendingReplies::bind(work.message.tenant_id(), work.message.id(), held_replies),
    };

    for reply in leading_replies {
        bound
            .transport
            .send_leading(reply.as_bytes())
            .await
            .map_err(LiveAcceptanceError::LeadingDelivery)?;
    }
    let accepted = repository
        .enqueue(&work)
        .await
        .map_err(LiveAcceptanceError::Storage)?
        .ok_or(LiveAcceptanceError::Rejected)?;
    if !work.matches(&accepted) {
        return Err(LiveAcceptanceError::Rejected);
    }
    let batch = DecodedObservationBatch::from_replay_outputs(accepted.message(), outputs);
    bound.confirm(ConfirmedEnqueue(accepted.message())).await?;
    Ok(AcceptedLiveFrame {
        work: accepted,
        batch,
        successor,
    })
}
