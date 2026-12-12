use std::{error::Error, fmt, num::NonZeroUsize};

use fleetiq_protocol_sdk::{ProposedReply, ReplyRelease};
use fleetiq_telemetry::AcceptedMessageId;

pub(super) fn stage_reply(
    proposed: ProposedReply,
    limit: NonZeroUsize,
) -> Result<StagedReply, ReplyStagingError> {
    if proposed.len() > limit.get() {
        return Err(ReplyStagingError::LimitExceeded {
            limit: limit.get(),
            attempted: proposed.len(),
        });
    }

    Ok(match proposed.release() {
        ReplyRelease::AfterProcessing => {
            let (bytes, _) = proposed.into_parts();
            StagedReply::Ready(OutboundReply(bytes))
        }
        ReplyRelease::AfterDurableAcceptance => {
            StagedReply::AwaitingDurableAcceptance(DeferredReply(proposed))
        }
    })
}

/// A validated reply classified by its remaining release condition.
///
/// Stage proposals through [`crate::FrameProcessingGate::apply`].
///
/// ```compile_fail,E0603
/// use fleetiq_protocol_host::reply_gate::stage_reply;
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StagedReply {
    /// The reply may be passed to host transport code.
    Ready(OutboundReply),
    /// The reply must wait for durable acceptance of its triggering frame.
    AwaitingDurableAcceptance(DeferredReply),
}

/// A validated proposal withheld for acceptance of its triggering frame.
///
/// Ingestion binds the proposal to the frame before persistence and settles it
/// only after confirming durable acceptance. Trusted IPC may transfer the
/// proposal for restaging with [`Self::into_proposal`].
///
/// An accepted-message value alone cannot authorize release.
///
/// ```compile_fail,E0599
/// use fleetiq_protocol_host::DeferredReply;
/// use fleetiq_telemetry::AcceptedMessage;
///
/// fn release_without_durable_confirmation(reply: DeferredReply, message: &AcceptedMessage) {
///     let _ = reply.release(message);
/// }
/// ```
#[derive(Clone, Eq, PartialEq)]
pub struct DeferredReply(ProposedReply);

impl DeferredReply {
    /// Transfers this opaque reply back into a proposal for a trusted IPC adapter.
    /// The durable-acceptance condition is preserved. This never creates an
    /// outbound reply; the receiving host must restage it and prove acceptance.
    ///
    #[must_use]
    pub fn into_proposal(self) -> ProposedReply {
        self.0
    }

    /// Returns the deferred reply length without exposing its bytes.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns whether the deferred reply has no bytes.
    ///
    /// A deferred reply originates from a nonempty [`ProposedReply`].
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for DeferredReply {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DeferredReply")
            .field("length", &self.len())
            .finish_non_exhaustive()
    }
}

/// Reply bytes validated and ready after processing.
#[derive(Clone, Eq, PartialEq)]
pub struct OutboundReply(Box<[u8]>);

impl OutboundReply {
    /// Returns the bytes that host transport code may write.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Consumes the reply and returns the bytes for host transport output.
    pub fn into_bytes(self) -> Box<[u8]> {
        self.0
    }

    /// Returns the reply length in bytes.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns whether the reply has no bytes.
    ///
    /// An outbound reply originates from a nonempty [`ProposedReply`].
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns no durable-acceptance evidence for this processing-ready reply.
    pub const fn durable_acceptance(&self) -> Option<&AcceptedMessageId> {
        None
    }
}

impl fmt::Debug for OutboundReply {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OutboundReply")
            .field("length", &self.len())
            .finish_non_exhaustive()
    }
}

/// Failure to stage a package-proposed reply.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplyStagingError {
    /// The reply exceeds the host's hard per-reply byte limit.
    LimitExceeded {
        /// Maximum bytes allowed in one reply.
        limit: usize,
        /// Bytes in the rejected reply.
        attempted: usize,
    },
}

impl fmt::Display for ReplyStagingError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LimitExceeded { limit, attempted } => write!(
                formatter,
                "protocol package proposed a {attempted}-byte reply, exceeding the {limit}-byte limit"
            ),
        }
    }
}

impl Error for ReplyStagingError {}

#[cfg(test)]
mod tests;
