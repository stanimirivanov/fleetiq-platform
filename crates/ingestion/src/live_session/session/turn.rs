//! Validates untrusted turn proposals before releasing any transport/persistence effect.
use super::{
    LIVE_STATE_LIMIT, LiveExecutor, LiveReplayRepository, LiveReplySink, LiveRoutingRepository,
    LiveSession, LiveSessionError, LiveStep, PinnedProtocolSession, UnixTimeMillis,
};
use crate::{
    DecodedObservationBatch, LivePrepared, PendingAcceptedMessage, PendingReplayWork,
    REPLAY_OUTPUT_LIMIT, ReplayContext, ReplayWork,
};
use crate::{replay::ValidatedReplayOutputs, reply_settlement::PendingReplies};
use fleetiq_protocol_host::{
    FrameProcessingGate, FrameProcessingLimits, OutboundReply, SessionState, StagedReply,
};
use fleetiq_protocol_sdk::{
    DecodedOutput, FrameProcessingOutput, ProposedReply, SessionStateAction,
};
use fleetiq_telemetry::{AcceptedMessage, AcceptedMessageId, AcceptedPayload};
use std::num::NonZeroUsize;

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

struct ValidatedTurn {
    batch: StagedReplayBatch,
    successor: SessionState,
    leading_replies: Vec<OutboundReply>,
    held_replies: PendingReplies<StagedReply>,
    new_pin: Option<PinnedProtocolSession>,
}

struct StagedReplayBatch {
    work: PendingReplayWork,
    outputs: ValidatedReplayOutputs,
}

impl StagedReplayBatch {
    fn finish_batch(
        self,
        accepted: &ReplayWork,
    ) -> Result<DecodedObservationBatch, LiveSessionError> {
        if !self.work.matches(accepted) {
            return Err(LiveSessionError::Rejected);
        }
        Ok(DecodedObservationBatch::from_replay_outputs(
            accepted.message(),
            self.outputs,
        ))
    }
}

impl<R: LiveRoutingRepository, Q: LiveReplayRepository, E: LiveExecutor> LiveSession<R, Q, E> {
    pub(super) async fn process(
        &mut self,
        received_at: UnixTimeMillis,
        sink: &mut impl LiveReplySink,
    ) -> Result<LiveStep, LiveSessionError> {
        let Some(ValidatedTurn {
            batch: staged,
            successor,
            leading_replies,
            held_replies,
            new_pin,
        }) = self.stage(received_at).await?
        else {
            return Ok(LiveStep::NeedMore);
        };

        for reply in leading_replies {
            sink.send(reply.as_bytes())
                .await
                .map_err(LiveSessionError::Transport)?;
        }
        let work = self
            .repository
            .enqueue(&staged.work)
            .await
            .map_err(storage)?
            .ok_or(LiveSessionError::Rejected)?;
        let batch = staged.finish_batch(&work)?;
        let receipt = ConfirmedEnqueue(work.message());
        for reply in held_replies
            .release_held(receipt)
            .map_err(|_| LiveSessionError::Rejected)?
        {
            sink.send(reply.as_bytes())
                .await
                .map_err(LiveSessionError::Transport)?;
        }

        let lease = self
            .repository
            .claim_exact(work.message())
            .await
            .map_err(storage)?
            .ok_or(LiveSessionError::LostLease)?;
        if lease.work != work
            || !self
                .repository
                .complete(&lease, &batch, successor.as_bytes())
                .await
                .map_err(storage)?
        {
            return Err(LiveSessionError::LostLease);
        }

        self.state = successor;
        self.sequence = work.context().sequence;
        if let Some(pin) = new_pin {
            self.pinned = Some(pin);
        }
        self.input.drain(..work.message().payload().len());
        Ok(LiveStep::Committed)
    }

    async fn stage(
        &self,
        received_at: UnixTimeMillis,
    ) -> Result<Option<ValidatedTurn>, LiveSessionError> {
        let release = self
            .routing
            .bootstrap(&self.channel)
            .await
            .map_err(storage)?
            .ok_or(LiveSessionError::Ineligible)?;
        if let Some(pin) = &self.pinned
            && (!self.routing.revalidate(pin).await.map_err(storage)?
                || pin.snapshot().release != release)
        {
            return Err(LiveSessionError::Ineligible);
        }
        let prepared = self
            .executor
            .prepare(
                &release,
                &self.input,
                self.state.as_bytes(),
                self.pinned.is_none(),
            )
            .await
            .map_err(LiveSessionError::Execution)?;
        let Some(LivePrepared {
            consumed,
            identity,
            state,
            outputs,
            replies,
        }) = prepared
        else {
            return Ok(None);
        };
        if consumed == 0 || consumed > self.input.len() {
            return Err(LiveSessionError::Rejected);
        }
        let new_pin = match (&self.pinned, identity) {
            (None, Some(claim)) => self
                .routing
                .resolve(self.channel.clone(), claim)
                .await
                .map_err(storage)?,
            (Some(_), None) => None,
            _ => return Err(LiveSessionError::Rejected),
        };
        let pinned = self
            .pinned
            .as_ref()
            .or(new_pin.as_ref())
            .ok_or(LiveSessionError::Ineligible)?;
        // Recheck immediately before any outbound effect. Concurrent later changes
        // may not cancel already-started bounded work; no future turn reuses this pin.
        if pinned.snapshot().release != release
            || !self.routing.revalidate(pinned).await.map_err(storage)?
        {
            return Err(LiveSessionError::Ineligible);
        }
        let work = self.work(pinned, &release, consumed, received_at)?;
        ValidatedTurn::stage(work, new_pin, state, outputs, replies).map(Some)
    }

    fn work(
        &self,
        pinned: &PinnedProtocolSession,
        release: &crate::ProtocolPackageRelease,
        consumed: usize,
        received_at: UnixTimeMillis,
    ) -> Result<PendingReplayWork, LiveSessionError> {
        Ok(PendingReplayWork {
            message: PendingAcceptedMessage::new(
                AcceptedMessageId::new(format!("tcp.{}.{}", self.session, self.sequence + 1))
                    .map_err(|_| LiveSessionError::Rejected)?,
                self.channel.tenant_id.clone(),
                pinned.snapshot().route.device_asset_id.clone(),
                release.package().clone(),
                received_at,
                AcceptedPayload::new(
                    self.input
                        .get(..consumed)
                        .ok_or(LiveSessionError::Rejected)?
                        .to_vec(),
                ),
            ),
            context: ReplayContext {
                session: self.session.clone(),
                sequence: self.sequence + 1,
                digest: release.artifact_digest(),
                world: self.channel.selection.world,
                execution: fleetiq_protocol_sdk::replay_wire::replay_fingerprint(),
                pre_state: self.state.as_bytes().to_vec(),
            },
        })
    }
}
fn storage(error: impl std::error::Error + Send + Sync + 'static) -> LiveSessionError {
    LiveSessionError::Storage(Box::new(error))
}

impl ValidatedTurn {
    fn stage(
        work: PendingReplayWork,
        new_pin: Option<PinnedProtocolSession>,
        state: Vec<u8>,
        outputs: Vec<DecodedOutput>,
        replies: Vec<ProposedReply>,
    ) -> Result<Self, LiveSessionError> {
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
        .map_err(|_| LiveSessionError::Rejected)?;
        let (outputs, replies) = validated.into_parts();
        work.validate().map_err(|_| LiveSessionError::Rejected)?;
        let outputs =
            ValidatedReplayOutputs::new(outputs).map_err(|_| LiveSessionError::Rejected)?;

        // A ready reply after a durability-gated reply must wait in package order.
        let mut leading_replies = Vec::new();
        let mut held_replies = Vec::new();
        for reply in replies {
            match reply {
                StagedReply::Ready(reply) if held_replies.is_empty() => leading_replies.push(reply),
                reply => held_replies.push(reply),
            }
        }
        let held_replies =
            PendingReplies::bind(work.message.tenant_id(), work.message.id(), held_replies);
        Ok(Self {
            batch: StagedReplayBatch { work, outputs },
            successor,
            leading_replies,
            held_replies,
            new_pin,
        })
    }
}
