//! TCP owns framing, routing and checkpoint advancement around live acceptance.
use super::{
    LiveExecutor, LiveReplayRepository, LiveReplySink, LiveRoutingRepository, LiveSession,
    LiveSessionError, LiveStep, PinnedProtocolSession, UnixTimeMillis,
};
use crate::{
    AcceptedLiveFrame, LiveAcceptanceError, LiveFrameDelivery, LivePrepared,
    PendingAcceptedMessage, PendingReplayWork, ReleasedFrameReply, ReplayContext, ReplayEffects,
    accept_live_frame,
};
use fleetiq_telemetry::{AcceptedMessage, AcceptedMessageId, AcceptedPayload};

struct TcpDelivery<'a, S>(&'a mut S);

impl<S: LiveReplySink> LiveFrameDelivery for TcpDelivery<'_, S> {
    type Error = std::io::Error;

    async fn send_leading(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.0.send(bytes).await
    }

    async fn on_confirmed(
        self,
        _: &AcceptedMessage,
        held: Vec<ReleasedFrameReply>,
    ) -> std::io::Result<()> {
        for reply in held {
            self.0.send(reply.as_bytes()).await?;
        }
        Ok(())
    }
}

impl<R: LiveRoutingRepository, Q: LiveReplayRepository, E: LiveExecutor> LiveSession<R, Q, E> {
    pub(super) async fn process(
        &mut self,
        received_at: UnixTimeMillis,
        sink: &mut impl LiveReplySink,
    ) -> Result<LiveStep, LiveSessionError> {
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
            return Ok(LiveStep::NeedMore);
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

        let AcceptedLiveFrame {
            work,
            batch,
            successor,
        } = accept_live_frame(
            &self.repository,
            work,
            ReplayEffects { outputs, state },
            replies,
            TcpDelivery(sink),
        )
        .await
        .map_err(|error| match error {
            LiveAcceptanceError::Rejected => LiveSessionError::Rejected,
            LiveAcceptanceError::Storage(error) => storage(error),
            LiveAcceptanceError::LeadingDelivery(error)
            | LiveAcceptanceError::CommittedDelivery(error) => LiveSessionError::Transport(error),
        })?;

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
