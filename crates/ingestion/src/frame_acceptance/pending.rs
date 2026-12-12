use std::fmt;

use fleetiq_protocol_host::DeferredReply;
use fleetiq_protocol_sdk::{DecodedOutput, assemble_observations};
use fleetiq_telemetry::AcceptedMessage;

use super::result::{DurablyAcceptedFrame, FrameAcceptanceError};
use crate::reply_settlement::PendingReplies;
use crate::{AcceptedMessageLog, PendingAcceptedMessage};

// Only this module can issue evidence once the returned message matches the candidate.
pub(crate) struct ConfirmedAppend<'a>(&'a AcceptedMessage);

impl<'a> ConfirmedAppend<'a> {
    pub(crate) const fn into_message(self) -> &'a AcceptedMessage {
        self.0
    }
}

/// Processed frame effects withheld until accepted-message durability succeeds.
#[derive(Clone, Eq, PartialEq)]
pub struct PendingFrameAcceptance {
    candidate: PendingAcceptedMessage,
    decoded_outputs: Vec<DecodedOutput>,
    deferred_replies: PendingReplies<DeferredReply>,
}

impl PendingFrameAcceptance {
    pub(super) fn new(
        candidate: PendingAcceptedMessage,
        decoded_outputs: Vec<DecodedOutput>,
        deferred_replies: Vec<DeferredReply>,
    ) -> Self {
        Self {
            deferred_replies: PendingReplies::bind(
                candidate.tenant_id(),
                candidate.id(),
                deferred_replies,
            ),
            candidate,
            decoded_outputs,
        }
    }

    /// Returns the complete message candidate supplied to the durable log.
    pub const fn candidate(&self) -> &PendingAcceptedMessage {
        &self.candidate
    }

    /// Returns the number of decoded outputs withheld before durability.
    pub fn decoded_output_count(&self) -> usize {
        self.decoded_outputs.len()
    }

    /// Returns the number of replies withheld before durability.
    pub fn deferred_reply_count(&self) -> usize {
        self.deferred_replies.len()
    }

    /// Durably appends the frame, assembles observations, and releases deferred replies.
    ///
    /// An append failure returns ownership of this pending value for an exact
    /// retry. A successful append is checked against the submitted candidate so
    /// a faulty log implementation cannot attach outputs or replies to unrelated
    /// acceptance evidence.
    ///
    /// # Errors
    ///
    /// Returns [`FrameAcceptanceError::Append`] when the durable log fails,
    /// [`FrameAcceptanceError::LogContractViolation`] when it returns a different
    /// accepted message, [`FrameAcceptanceError::ObservationAssembly`] when
    /// output positions cannot be represented by observation identity, or
    /// [`FrameAcceptanceError::ReplyBindingMismatch`] when the held replies
    /// fail the receipt's frame identity check.
    ///
    /// # Example
    ///
    /// Preparing the frame binds deferred replies to the trusted tenant and
    /// message identity. A processing reply is eligible immediately. Once the
    /// log confirms that the exact frame is durable, ingestion uses that receipt
    /// to release the bound replies with their accepted-message identity.
    ///
    /// ```
    /// use std::{convert::Infallible, num::NonZeroUsize};
    /// use fleetiq_domain::{AssetId, TenantId, UnixTimeMillis};
    /// use fleetiq_ingestion::{
    ///     AcceptedMessageAppendOutcome, AcceptedMessageLog, FrameAcceptanceContext,
    ///     PendingAcceptedMessage, PreparedFrameAcceptance,
    /// };
    /// use fleetiq_protocol_host::{
    ///     FramePoll, FrameProcessingGate, FrameProcessingLimits, SessionInputBuffer, SessionState,
    /// };
    /// use fleetiq_protocol_sdk::{
    ///     DecodedMeasurement, DecodedOutput, DecodedValue, DeviceEndpointId, FrameBoundary,
    ///     FrameProcessingOutput, ObservationQuality, ProposedReply, ReplyRelease,
    ///     SessionStateAction, SourceSignalId,
    /// };
    /// use fleetiq_telemetry::{
    ///     AcceptedMessageId, ProtocolPackageId, ProtocolPackageRef, ProtocolPackageVersion,
    /// };
    ///
    /// // The example log simulates the confirmation returned by durable storage.
    /// struct ExampleLog;
    /// impl AcceptedMessageLog for ExampleLog {
    ///     type Error = Infallible;
    ///
    ///     async fn append<'a>(
    ///         &'a self,
    ///         candidate: &'a PendingAcceptedMessage,
    ///     ) -> Result<AcceptedMessageAppendOutcome, Infallible> {
    ///         Ok(AcceptedMessageAppendOutcome::Appended(
    ///             candidate.clone().into_accepted_message(),
    ///         ))
    ///     }
    /// }
    ///
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # let limit = NonZeroUsize::new(32).unwrap();
    /// # let mut buffer = SessionInputBuffer::new(limit);
    /// # buffer.push(b"S42")?;
    /// # let FramePoll::Frame(frame) = buffer.poll_frame(|_| {
    /// #     Ok::<_, Infallible>(FrameBoundary::Frame { length: NonZeroUsize::new(3).unwrap() })
    /// # })? else { panic!("the example supplied a complete frame") };
    /// # let context = FrameAcceptanceContext::new(
    /// #     AcceptedMessageId::new("msg-42")?,
    /// #     TenantId::new("tenant-a")?,
    /// #     AssetId::new("device-a")?,
    /// #     ProtocolPackageRef::new(
    /// #         ProtocolPackageId::new("custom")?, ProtocolPackageVersion::new("1")?,
    /// #     ),
    /// #     UnixTimeMillis::new(1000),
    /// # );
    /// let output = DecodedOutput::new(
    ///     DeviceEndpointId::new("engine")?,
    ///     SourceSignalId::new("speed")?,
    ///     DecodedMeasurement::new(DecodedValue::Integer(42), None, ObservationQuality::Good)?,
    ///     None,
    /// );
    /// let effects = FrameProcessingOutput::new(
    ///     vec![output],
    ///     SessionStateAction::Keep,
    ///     vec![
    ///         ProposedReply::new(b"seen".as_slice(), ReplyRelease::AfterProcessing)?,
    ///         ProposedReply::new(b"ack".as_slice(), ReplyRelease::AfterDurableAcceptance)?,
    ///     ],
    /// );
    /// # let gate = FrameProcessingGate::new(FrameProcessingLimits::new(limit, limit, limit, limit));
    /// let validated = gate.apply(&mut SessionState::new(limit), effects)?;
    /// let (ready, pending) = PreparedFrameAcceptance::new(context, frame, validated).into_parts();
    /// assert_eq!(ready[0].as_bytes(), b"seen");
    /// assert_eq!(pending.deferred_reply_count(), 1);
    ///
    /// let accepted = pending.accept(&ExampleLog).await?;
    /// assert_eq!(accepted.message().payload().as_bytes(), b"S42");
    /// assert_eq!(accepted.observations()[0].id(), &accepted.message().decoded_observation_id(0));
    /// assert_eq!(accepted.released_replies()[0].as_bytes(), b"ack");
    /// assert_eq!(accepted.released_replies()[0].durable_acceptance(), Some(accepted.message().id()));
    /// # Ok(())
    /// # }
    /// ```
    pub async fn accept<L>(
        self,
        log: &L,
    ) -> Result<DurablyAcceptedFrame, FrameAcceptanceError<L::Error>>
    where
        L: AcceptedMessageLog,
    {
        let append_outcome = match log.append(&self.candidate).await {
            Ok(outcome) => outcome,
            Err(source) => {
                return Err(FrameAcceptanceError::Append {
                    source,
                    pending: Box::new(self),
                });
            }
        };

        if !self.candidate.has_same_content_as(append_outcome.message()) {
            return Err(FrameAcceptanceError::LogContractViolation {
                pending: Box::new(self),
                returned: Box::new(append_outcome),
            });
        }

        let observations = match assemble_observations(
            append_outcome.message(),
            self.decoded_outputs.iter().cloned(),
        ) {
            Ok(observations) => observations,
            Err(source) => {
                return Err(FrameAcceptanceError::ObservationAssembly {
                    source,
                    append_outcome: Box::new(append_outcome),
                    decoded_outputs: self.decoded_outputs.into_boxed_slice(),
                    deferred_replies: self.deferred_replies.into_deferred_replies(),
                });
            }
        };
        let receipt = ConfirmedAppend(append_outcome.message());
        let released_replies = match self.deferred_replies.release(receipt) {
            Ok(replies) => replies,
            Err(deferred_replies) => {
                return Err(FrameAcceptanceError::ReplyBindingMismatch {
                    pending: Box::new(Self {
                        deferred_replies,
                        ..self
                    }),
                    append_outcome: Box::new(append_outcome),
                });
            }
        };

        Ok(DurablyAcceptedFrame::new(
            append_outcome,
            observations,
            released_replies,
        ))
    }
}

impl fmt::Debug for PendingFrameAcceptance {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PendingFrameAcceptance")
            .field("candidate", &self.candidate)
            .field("decoded_output_count", &self.decoded_outputs.len())
            .field("deferred_reply_count", &self.deferred_replies.len())
            .finish_non_exhaustive()
    }
}
