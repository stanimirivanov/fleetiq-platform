use std::fmt;

use fleetiq_domain::TenantId;
use fleetiq_protocol_host::{DeferredReply, StagedReply};
use fleetiq_telemetry::{AcceptedMessage, AcceptedMessageId};

/// A reply made eligible by ingestion after durable acceptance of a frame.
///
/// A durability-gated reply retains the message ID from the matching receipt.
/// Ingestion issues those receipts inside its durable operations.
///
/// ```compile_fail,E0603
/// use fleetiq_ingestion::reply_settlement::DurableFrameReceipt;
/// ```
#[derive(Clone, Eq, PartialEq)]
pub struct ReleasedFrameReply {
    bytes: Box<[u8]>,
    durable_acceptance: Option<AcceptedMessageId>,
}

impl ReleasedFrameReply {
    fn after_durable_acceptance(reply: DeferredReply, message_id: &AcceptedMessageId) -> Self {
        let (bytes, _) = reply.into_proposal().into_parts();
        Self {
            bytes,
            durable_acceptance: Some(message_id.clone()),
        }
    }

    /// Returns the bytes that host transport code may write.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Consumes the reply and returns the bytes for host transport output.
    pub fn into_bytes(self) -> Box<[u8]> {
        self.bytes
    }

    /// Returns the reply length in bytes.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Returns whether the reply has no bytes.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Returns the accepted-message ID when the proposal required durability.
    pub const fn durable_acceptance(&self) -> Option<&AcceptedMessageId> {
        self.durable_acceptance.as_ref()
    }
}

impl fmt::Debug for ReleasedFrameReply {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReleasedFrameReply")
            .field("length", &self.len())
            .field("durable_acceptance", &self.durable_acceptance)
            .finish_non_exhaustive()
    }
}

/// Evidence issued by ingestion after the owning storage operation succeeds.
pub(crate) struct DurableFrameReceipt<'a>(&'a AcceptedMessage);

impl<'a> DurableFrameReceipt<'a> {
    pub(crate) const fn confirmed(message: &'a AcceptedMessage) -> Self {
        Self(message)
    }
}

/// One frame's held replies in package-emission order.
#[derive(Clone, Eq, PartialEq)]
pub(crate) struct PendingReplies<T> {
    tenant_id: TenantId,
    message_id: AcceptedMessageId,
    replies: Vec<T>,
}

impl<T> PendingReplies<T> {
    pub(crate) fn bind(
        tenant_id: &TenantId,
        message_id: &AcceptedMessageId,
        replies: Vec<T>,
    ) -> Self {
        Self {
            tenant_id: tenant_id.clone(),
            message_id: message_id.clone(),
            replies,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.replies.len()
    }

    fn release_with(
        self,
        receipt: &DurableFrameReceipt<'_>,
        mut release: impl FnMut(T, &AcceptedMessageId) -> ReleasedFrameReply,
    ) -> Result<Vec<ReleasedFrameReply>, Self> {
        let message = receipt.0;
        if message.tenant_id() != &self.tenant_id || message.id() != &self.message_id {
            return Err(self);
        }

        Ok(self
            .replies
            .into_iter()
            .map(|reply| release(reply, message.id()))
            .collect())
    }
}

impl PendingReplies<DeferredReply> {
    pub(crate) fn release(
        self,
        receipt: &DurableFrameReceipt<'_>,
    ) -> Result<Vec<ReleasedFrameReply>, Self> {
        self.release_with(receipt, ReleasedFrameReply::after_durable_acceptance)
    }

    pub(crate) fn into_deferred_replies(self) -> Box<[DeferredReply]> {
        self.replies.into_boxed_slice()
    }
}

impl PendingReplies<StagedReply> {
    pub(crate) fn release_held(
        self,
        receipt: &DurableFrameReceipt<'_>,
    ) -> Result<Vec<ReleasedFrameReply>, Self> {
        self.release_with(receipt, |reply, message_id| match reply {
            StagedReply::Ready(reply) => ReleasedFrameReply {
                bytes: reply.into_bytes(),
                durable_acceptance: None,
            },
            StagedReply::AwaitingDurableAcceptance(reply) => {
                ReleasedFrameReply::after_durable_acceptance(reply, message_id)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use fleetiq_domain::{AssetId, UnixTimeMillis};
    use fleetiq_protocol_host::{FrameProcessingGate, FrameProcessingLimits, SessionState};
    use fleetiq_protocol_sdk::{
        FrameProcessingOutput, ProposedReply, ReplyRelease, SessionStateAction,
    };
    use fleetiq_telemetry::{
        AcceptedPayload, ProtocolPackageId, ProtocolPackageRef, ProtocolPackageVersion,
    };

    use super::{
        AcceptedMessage, AcceptedMessageId, DurableFrameReceipt, PendingReplies, TenantId,
    };

    #[test]
    fn held_replies_require_a_receipt_for_the_bound_tenant_and_message() {
        let reply =
            ProposedReply::new(b"ack".as_slice(), ReplyRelease::AfterDurableAcceptance).unwrap();
        let limit = NonZeroUsize::new(8).unwrap();
        let gate = FrameProcessingGate::new(FrameProcessingLimits::new(limit, limit, limit, limit));
        let (_, staged) = gate
            .apply(
                &mut SessionState::new(limit),
                FrameProcessingOutput::new(Vec::new(), SessionStateAction::Keep, vec![reply]),
            )
            .unwrap()
            .into_parts();
        let tenant_id = TenantId::new("tenant-a").unwrap();
        let message_id = AcceptedMessageId::new("message-a").unwrap();
        for (tenant, message) in [("tenant-a", "message-b"), ("tenant-b", "message-a")] {
            let accepted = AcceptedMessage::new(
                AcceptedMessageId::new(message).unwrap(),
                TenantId::new(tenant).unwrap(),
                AssetId::new("device-a").unwrap(),
                ProtocolPackageRef::new(
                    ProtocolPackageId::new("example").unwrap(),
                    ProtocolPackageVersion::new("1").unwrap(),
                ),
                UnixTimeMillis::new(1),
                AcceptedPayload::new(b"frame".as_slice()),
            );
            let pending = PendingReplies::bind(&tenant_id, &message_id, staged.clone());

            assert!(
                pending
                    .release_held(&DurableFrameReceipt::confirmed(&accepted))
                    .is_err()
            );
        }
    }
}
