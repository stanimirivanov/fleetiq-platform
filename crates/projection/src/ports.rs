//! Ports are consumed by projection, with no SQL, task scheduler or transport types.
use crate::CurrentPropertySnapshot;
use fleetiq_domain::{SignalTarget, TenantId};
use std::{error::Error, fmt, future::Future};

/// The validated number of queue entries consumed by one committed batch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AppliedBatchCount(u16);

impl AppliedBatchCount {
    /// Validates a batch count from 1 through 100 inclusive.
    ///
    /// # Errors
    /// Returns [`InvalidAppliedBatchCount`] for a count outside this range.
    pub fn new(count: u16) -> Result<Self, InvalidAppliedBatchCount> {
        if (1..=100).contains(&count) {
            Ok(Self(count))
        } else {
            Err(InvalidAppliedBatchCount)
        }
    }

    /// Returns the number of queue entries applied.
    pub const fn get(self) -> u16 {
        self.0
    }
}

/// The applied count is outside the permitted batch size.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidAppliedBatchCount;

impl fmt::Display for InvalidAppliedBatchCount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("projection batch count must be between 1 and 100")
    }
}

impl Error for InvalidAppliedBatchCount {}

/// One atomic bounded batch result; absence of work is not a health assertion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProjectionTick {
    /// No eligible tenant had committed pending work when inspected.
    Idle,
    /// Applied this many queue entries and committed one tenant revision.
    Applied(AppliedBatchCount),
}
/// Settlement of an unsuccessful rebuild request.
///
/// Error formatting redacts the underlying failure. Inspect [`Error::source`]
/// for the original cause in trusted contexts.
pub enum RebuildError<E> {
    /// The request did not commit a new generation.
    Aborted(E),
    /// Commit may have succeeded. Wait for the database transaction to settle,
    /// then verify the visible generation and revision before retrying.
    CommitOutcomeUnknown(E),
}

impl<E> fmt::Display for RebuildError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Aborted(_) => "projection rebuild aborted",
            Self::CommitOutcomeUnknown(_) => "projection rebuild commit outcome unknown",
        })
    }
}

impl<E> fmt::Debug for RebuildError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl<E: Error + 'static> Error for RebuildError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Aborted(error) | Self::CommitOutcomeUnknown(error) => Some(error),
        }
    }
}

/// A rebuild staged inside one uncommitted transaction under the tenant projector lock.
///
/// Dropping it before attempting commit aborts the rebuild. Dropping an in-flight
/// commit future can leave its settlement unknown. Wait for the database
/// transaction to settle before verifying the visible generation and revision.
pub trait PreparedRebuild: Send {
    /// Infrastructure or invalid durable-state failure.
    type Error: Error + Send + Sync + 'static;

    /// Commits the staged rebuild and waits for acknowledgement.
    fn commit(self) -> impl Future<Output = Result<(), RebuildError<Self::Error>>> + Send;
}

/// Durable projector and operator-controlled atomic rebuild boundary.
///
/// Implementations serialize per tenant and atomically consume at most 100
/// queued immutable facts with their current rows and checkpoint. There is no
/// sequence watermark: a later commit with an older queue ID remains pending.
/// Rebuild uses one consistent history snapshot, advances generation/revision,
/// and cannot discard facts committed outside that snapshot. A cancelled tick may
/// have committed. Retrying consults the durable queue, which may return Idle.
pub trait ProjectionMaintenance: Send + Sync {
    /// Infrastructure or invalid durable-state failure.
    type Error: Error + Send + Sync + 'static;
    /// Processes one bounded transaction, rechecking active tenant state.
    fn tick(&self) -> impl Future<Output = Result<ProjectionTick, Self::Error>> + Send;
    /// Stages a rebuild of one active tenant. Failure or cancellation aborts the request.
    fn prepare_rebuild(
        &self,
        tenant: &TenantId,
    ) -> impl Future<Output = Result<impl PreparedRebuild<Error = Self::Error>, Self::Error>> + Send;

    /// Recomputes one active tenant and reports the settlement of its atomic commit.
    ///
    /// Callers imposing a deadline should time preparation and commit separately.
    /// Cancellation during commit can leave its outcome unknown. Follow the
    /// recovery procedure for [`RebuildError::CommitOutcomeUnknown`].
    fn rebuild(
        &self,
        tenant: &TenantId,
    ) -> impl Future<Output = Result<(), RebuildError<Self::Error>>> + Send {
        async move {
            self.prepare_rebuild(tenant)
                .await
                .map_err(RebuildError::Aborted)?
                .commit()
                .await
        }
    }
}
/// Reads one complete exact-property projection in a repeatable database view.
pub trait CurrentStateRepository: Send + Sync {
    /// Infrastructure or invalid immutable-reference failure.
    type Error: Error + Send + Sync + 'static;
    /// Returns None only when this exact installed property does not exist.
    /// Known properties with no materialized value return an empty snapshot.
    fn snapshot(
        &self,
        tenant: &TenantId,
        target: &SignalTarget,
    ) -> impl Future<Output = Result<Option<CurrentPropertySnapshot>, Self::Error>> + Send;
}

#[cfg(test)]
mod tests {
    use crate::{AppliedBatchCount, RebuildError};
    use std::{error::Error, io};

    #[test]
    fn applied_batch_count_accepts_only_one_through_one_hundred() {
        assert!(AppliedBatchCount::new(0).is_err());
        assert_eq!(AppliedBatchCount::new(1).unwrap().get(), 1);
        assert_eq!(AppliedBatchCount::new(100).unwrap().get(), 100);
        assert!(AppliedBatchCount::new(101).is_err());
    }

    #[test]
    fn rebuild_error_formats_redact_the_cause_and_keep_it_available() {
        let detail = "private database detail";
        for (error, message) in [
            (
                RebuildError::Aborted(io::Error::other(detail)),
                "projection rebuild aborted",
            ),
            (
                RebuildError::CommitOutcomeUnknown(io::Error::other(detail)),
                "projection rebuild commit outcome unknown",
            ),
        ] {
            assert_eq!(error.to_string(), message);
            assert_eq!(format!("{error:?}"), message);
            assert_eq!(error.source().unwrap().to_string(), detail);
        }
    }
}
