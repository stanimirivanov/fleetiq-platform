//! Owns admitted export bytes, local capacity and final-frame settlement.
//!
//! The route hands over the source bytes and both admission resources after
//! loading the artifact. The watchdog and body drop end delivery even while
//! the transport is idle. Deadline and termination checks take precedence
//! over a release acknowledgment when deciding whether to offer the final frame.
//! Dropped or expired transfers leave any outstanding reservation to expire.
//! Cancelling a release cannot undo a deletion already committed by PostgreSQL.

use axum::body::{Body, Bytes};
use fleetiq_domain::TenantId;
use fleetiq_history::lifecycle::BudgetAdmission;
use fleetiq_postgres::PostgresHistoryBudgets;
use futures_util::stream::unfold;
use std::{
    io, mem,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
};
use tokio::{
    sync::{OwnedSemaphorePermit, oneshot},
    task::AbortHandle,
    time::Instant,
};

const FRAME_BYTES: usize = 65_536;

/// Tenant-scoped durable admission held by the route and then the body.
pub(super) struct Reservation {
    budget: PostgresHistoryBudgets,
    tenant: TenantId,
    id: i64,
}

impl Reservation {
    /// Wraps successful admission so the body requires a reservation.
    pub(super) fn from_admission(
        budget: PostgresHistoryBudgets,
        tenant: TenantId,
        admission: BudgetAdmission,
    ) -> Option<Self> {
        let BudgetAdmission::Reserved(id) = admission else {
            return None;
        };
        Some(Self { budget, tenant, id })
    }

    /// The tenant whose admitted artifact the route can load.
    pub(super) const fn tenant(&self) -> &TenantId {
        &self.tenant
    }

    /// Settles this reservation. On failure, durable expiry remains available.
    pub(super) async fn release(self) -> Result<(), sqlx::Error> {
        self.budget.release(&self.tenant, self.id).await
    }
}

enum State {
    Active {
        bytes: Bytes,
        reservation: Reservation,
        permit: OwnedSemaphorePermit,
    },
    Finalizing {
        release: AbortHandle,
        permit: OwnedSemaphorePermit,
    },
    Terminal,
}

impl State {
    fn terminate(&mut self) {
        if let Self::Finalizing { release, permit } = mem::replace(self, Self::Terminal) {
            drop(permit);
            release.abort();
        }
    }
}

enum Frame {
    More(Bytes),
    Final(Bytes, oneshot::Receiver<bool>),
}

struct Shared {
    state: Mutex<State>,
    deadline: Instant,
    watchdog: OnceLock<AbortHandle>,
}

impl Shared {
    fn lock_state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| {
            // A poisoned transfer cannot deliver another frame. Leave durable
            // admission to expire and perform the same local cleanup as the watchdog.
            let mut state = poisoned.into_inner();
            state.terminate();
            state
        })
    }

    fn next_frame(self: &Arc<Self>) -> Result<Frame, io::Error> {
        let mut state = self.lock_state();
        if Instant::now() >= self.deadline {
            state.terminate();
            return Err(deadline_error());
        }
        let mut previous = mem::replace(&mut *state, State::Terminal);
        let State::Active {
            mut bytes,
            reservation,
            permit,
        } = previous
        else {
            previous.terminate();
            return Err(deadline_error());
        };

        // A stalled frame must not retain the full source allocation.
        let count = bytes.len().min(FRAME_BYTES);
        let Some(frame) = bytes.get(..count) else {
            return Err(io::Error::other("invalid export frame bounds"));
        };
        let chunk = Bytes::copy_from_slice(frame);
        if count < bytes.len() {
            if Instant::now() >= self.deadline {
                return Err(deadline_error());
            }
            *state = State::Active {
                bytes: bytes.split_off(count),
                reservation,
                permit,
            };
            return Ok(Frame::More(chunk));
        }

        drop(bytes);
        let (finished, completion) = oneshot::channel();
        let retained = self.clone();
        let deadline = self.deadline;
        // Settlement must be polled even if the transport stops polling. Keep
        // the local permit reachable until cancellation or watchdog expiry.
        let release = tokio::spawn(async move {
            let result = tokio::time::timeout_at(deadline, reservation.release()).await;
            drop(retained);
            finished.send(matches!(result, Ok(Ok(())))).ok();
        });
        *state = State::Finalizing {
            release: release.abort_handle(),
            permit,
        };
        Ok(Frame::Final(chunk, completion))
    }

    fn finish(&self, acknowledged: bool) -> Result<(), io::Error> {
        let mut state = self.lock_state();
        let complete = acknowledged
            && matches!(*state, State::Finalizing { .. })
            && Instant::now() < self.deadline;
        state.terminate();
        if complete {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "export transfer did not complete",
            ))
        }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        if let Some(watchdog) = self.watchdog.get() {
            watchdog.abort();
        }
    }
}

struct BodyOwner(Arc<Shared>);

impl Drop for BodyOwner {
    fn drop(&mut self) {
        // Finalization retains shared state until the release task stops. An
        // active body has no release task, so its owner frees local resources.
        if let State::Finalizing { release, .. } = &*self.0.lock_state() {
            release.abort();
        }
    }
}

fn deadline_error() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "export transfer deadline")
}

/// Takes ownership of admission and starts the watchdog before the first poll.
pub(super) fn stream(
    bytes: Bytes,
    permit: OwnedSemaphorePermit,
    reservation: Reservation,
    deadline: Instant,
) -> Body {
    let shared = Arc::new(Shared {
        state: Mutex::new(State::Active {
            bytes,
            reservation,
            permit,
        }),
        deadline,
        watchdog: OnceLock::new(),
    });
    shared.watchdog.get_or_init(|| {
        let weak = Arc::downgrade(&shared);
        tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            if let Some(shared) = weak.upgrade() {
                shared.lock_state().terminate();
            }
        })
        .abort_handle()
    });
    Body::from_stream(unfold(Some(BodyOwner(shared)), |owner| async move {
        let owner = owner?;
        Some(match owner.0.next_frame() {
            Ok(Frame::More(chunk)) => (Ok(chunk), Some(owner)),
            Ok(Frame::Final(chunk, completion)) => {
                let acknowledged = completion.await.unwrap_or(false);
                (owner.0.finish(acknowledged).map(|()| chunk), None)
            }
            Err(error) => (Err(error), None),
        })
    }))
}

#[cfg(test)]
mod tests;
