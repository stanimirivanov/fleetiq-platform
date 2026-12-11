use std::{error::Error, fmt};

use super::ProjectionDelta;

/// Monotonic revision within one authorized projection stream.
///
/// Revisions are scoped to a projection, such as one tenant and query. They are
/// continuity tokens rather than globally comparable domain revisions. Zero is
/// a valid initial revision for a projection with no committed changes.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ProjectionRevision(u64);

impl ProjectionRevision {
    /// Returns the initial projection revision.
    pub const fn initial() -> Self {
        Self(0)
    }

    /// Constructs a revision from its transport-independent numeric value.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the numeric revision value.
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Returns the next revision without wrapping at the numeric limit.
    ///
    /// # Errors
    ///
    /// Returns [`RevisionOverflowError`] when this revision is `u64::MAX`.
    pub fn checked_next(self) -> Result<Self, RevisionOverflowError> {
        self.0.checked_add(1).map(Self).ok_or(RevisionOverflowError)
    }
}

/// Failure to advance beyond the largest representable projection revision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RevisionOverflowError;

impl fmt::Display for RevisionOverflowError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("projection revision cannot advance beyond u64::MAX")
    }
}

impl Error for RevisionOverflowError {}

/// Tracks the last projection revision applied by a live consumer.
///
/// Bind the cursor and its local state to one authorized projection stream.
/// On a [`ResnapshotRequired`](super::ResnapshotRequired) message, discard that
/// state, obtain a new authorized snapshot, and initialize a cursor from it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RevisionCursor {
    current: ProjectionRevision,
}

impl RevisionCursor {
    /// Starts a cursor at the revision supplied by a full snapshot.
    pub const fn from_snapshot<T>(snapshot: &super::ProjectionSnapshot<T>) -> Self {
        Self {
            current: snapshot.revision(),
        }
    }

    /// Constructs a cursor from a previously retained revision.
    pub const fn new(current: ProjectionRevision) -> Self {
        Self { current }
    }

    /// Returns the last revision applied by the consumer.
    pub const fn current(self) -> ProjectionRevision {
        self.current
    }

    /// Applies a delta from the cursor's current revision and records its result.
    ///
    /// Calls `apply_changes` once with the borrowed changes after checking the
    /// base revision. The cursor advances only when `apply_changes` succeeds.
    /// If applying changes can fail after modifying local state, the caller
    /// must stage or roll back those changes to preserve the previous state
    /// before retrying.
    ///
    /// # Errors
    ///
    /// Returns [`RevisionCursorError::RevisionMismatch`] without calling
    /// `apply_changes` when the base revision differs from the cursor's
    /// current revision. Returns [`RevisionCursorError::ApplicationFailed`]
    /// with the application error if `apply_changes` fails. Either error leaves
    /// the cursor at its original revision.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::convert::Infallible;
    ///
    /// use fleetiq_live::{ProjectionDelta, ProjectionRevision, ProjectionSnapshot, RevisionCursor};
    ///
    /// let base = ProjectionRevision::new(4);
    /// let next = ProjectionRevision::new(7);
    /// let snapshot = ProjectionSnapshot::new(base, vec!["asset-a"]);
    /// let mut cursor = RevisionCursor::from_snapshot(&snapshot);
    /// let mut assets = snapshot.into_items();
    /// let delta = ProjectionDelta::new(base, next, vec!["asset-b"])?;
    ///
    /// cursor.try_apply_delta(&delta, |changes| {
    ///     assets.extend_from_slice(changes);
    ///     Ok::<(), Infallible>(())
    /// })?;
    ///
    /// assert_eq!(assets, ["asset-a", "asset-b"]);
    /// assert_eq!(cursor.current(), next);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn try_apply_delta<T, E>(
        &mut self,
        delta: &ProjectionDelta<T>,
        apply_changes: impl FnOnce(&[T]) -> Result<(), E>,
    ) -> Result<(), RevisionCursorError<E>> {
        if delta.base_revision() != self.current {
            return Err(RevisionCursorError::RevisionMismatch {
                current: self.current,
                delta_base: delta.base_revision(),
            });
        }

        apply_changes(delta.changes()).map_err(RevisionCursorError::ApplicationFailed)?;
        self.current = delta.revision();
        Ok(())
    }
}

/// Describes why a live consumer cannot apply the next delta safely.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RevisionCursorError<E> {
    /// The delta does not begin at the consumer's current revision.
    RevisionMismatch {
        /// Last revision successfully applied by the consumer.
        current: ProjectionRevision,
        /// Base revision required by the rejected delta.
        delta_base: ProjectionRevision,
    },
    /// The caller's application step returned an error.
    ApplicationFailed(E),
}

impl<E: fmt::Display> fmt::Display for RevisionCursorError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RevisionMismatch {
                current,
                delta_base,
            } => write!(
                formatter,
                "projection cursor is at revision {}; delta requires revision {}",
                current.get(),
                delta_base.get()
            ),
            Self::ApplicationFailed(error) => {
                write!(formatter, "could not apply projection changes: {error}")
            }
        }
    }
}

impl<E: Error + 'static> Error for RevisionCursorError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::RevisionMismatch { .. } => None,
            Self::ApplicationFailed(error) => Some(error),
        }
    }
}
