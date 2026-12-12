//! One in-memory owner per socket. Observed completion precedes local advancement.
mod turn;
use super::{
    LiveExecutor, LiveReplayRepository, LiveReplySink, LiveRoutingRepository, LiveSessionError,
};
use crate::{
    PinnedProtocolSession, ProtocolRoutingService, REPLAY_FRAME_LIMIT, REPLAY_STATE_LIMIT,
    RegisteredIdentityChannel,
};
use fleetiq_domain::UnixTimeMillis;
use fleetiq_protocol_host::SessionState;
use std::{fmt, num::NonZeroUsize};
pub(crate) use turn::ConfirmedEnqueue;

/// A live checkpoint must fit the durable replay state budget.
const LIVE_STATE_LIMIT: NonZeroUsize = NonZeroUsize::new(REPLAY_STATE_LIMIT).unwrap();
/// Maximum successfully processed frames per connection; reconnect creates new identities.
const MAX_SESSION_TURNS: u32 = 256;
/// One framing poll's next action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiveStep {
    /// The buffer remains unchanged; read more within the same bounds/deadline.
    NeedMore,
    /// Complete effects and checkpoint committed; another buffered prefix may run.
    Committed,
}
/// Coordinates policy and durable effects without owning a socket, task or clock.
/// Any error or cancellation makes this instance unusable; discard its connection.
pub struct LiveSession<R, Q, E> {
    channel: RegisteredIdentityChannel,
    routing: ProtocolRoutingService<R>,
    repository: Q,
    pub(super) executor: E,
    pinned: Option<PinnedProtocolSession>,
    input: Vec<u8>,
    state: SessionState,
    session: String,
    sequence: u32,
    polls: u32,
    received: usize,
    failed: bool,
}

impl<R, Q, E> fmt::Debug for LiveSession<R, Q, E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LiveSession")
            .field("sequence", &self.sequence)
            .field("polls", &self.polls)
            .field("received", &self.received)
            .field("failed", &self.failed)
            .finish_non_exhaustive()
    }
}
impl<R: LiveRoutingRepository, Q: LiveReplayRepository, E: LiveExecutor> LiveSession<R, Q, E> {
    /// Binds explicit host scope and an independently random per-connection nonce.
    pub fn new(
        nonce: [u8; 16],
        channel: RegisteredIdentityChannel,
        routing: R,
        repository: Q,
        executor: E,
    ) -> Self {
        let session = nonce
            .into_iter()
            .flat_map(|byte| [byte >> 4, byte & 15])
            .map(|digit| {
                char::from(if digit < 10 {
                    b'0' + digit
                } else {
                    b'a' + digit - 10
                })
            })
            .collect();
        Self {
            channel,
            routing: ProtocolRoutingService::new(routing),
            repository,
            executor,
            pinned: None,
            input: Vec::new(),
            state: SessionState::new(LIVE_STATE_LIMIT),
            session,
            sequence: 0,
            polls: 0,
            received: 0,
            failed: false,
        }
    }
    #[cfg(test)]
    pub(super) fn retained_checkpoint(&self) -> (&[u8], u32) {
        (self.state.as_bytes(), self.sequence)
    }

    /// Remaining host-buffer allowance. A full incomplete buffer must be rejected.
    pub fn available(&self) -> usize {
        REPLAY_FRAME_LIMIT - self.input.len()
    }
    /// Whether there are bytes to frame without reading another socket chunk.
    pub fn has_input(&self) -> bool {
        !self.input.is_empty()
    }
    /// Appends socket bytes within 64-KiB buffer and one-MiB lifetime quotas.
    /// # Errors
    /// Rejects excess bytes or any reuse after a terminal failure/cancellation.
    pub fn push(&mut self, bytes: &[u8]) -> Result<(), LiveSessionError> {
        if self.failed
            || bytes.len() > self.available()
            || self.received.saturating_add(bytes.len()) > 1024 * 1024
        {
            self.failed = true;
            return Err(LiveSessionError::Rejected);
        }
        self.received += bytes.len();
        self.input.extend_from_slice(bytes);
        Ok(())
    }
    /// Processes at most one prefix and releases replies only at their minimum stage.
    ///
    /// Dropping an in-flight turn after polling begins makes the session terminal.
    /// A reply write already in progress may have reached the peer. The session
    /// sends no further replies after cancellation. It advances its checkpoint
    /// and sequence and consumes the frame only after observing successful
    /// completion of the exact work.
    ///
    /// Cancellation while completion is pending can leave a committed result in
    /// storage and the prior checkpoint in memory. Recovery sees the durable
    /// outcome. After durable enqueue, replay can recover unfinished work under
    /// the ordinary lease policy and sends no replies.
    ///
    /// # Errors
    /// Any policy, routing, execution, storage or transport failure is terminal.
    pub async fn step(
        &mut self,
        received_at: UnixTimeMillis,
        sink: &mut impl LiveReplySink,
    ) -> Result<LiveStep, LiveSessionError> {
        if self.failed
            || self.input.is_empty()
            || self.sequence >= MAX_SESSION_TURNS
            || self.polls >= 512
        {
            self.failed = true;
            return Err(LiveSessionError::Rejected);
        }
        self.failed = true;
        self.polls += 1;
        let result = self.process(received_at, sink).await;
        if result.is_ok() {
            self.failed = false;
        }
        result
    }
}
