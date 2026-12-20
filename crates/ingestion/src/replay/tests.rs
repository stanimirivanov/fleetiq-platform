use super::*;
use fleetiq_domain::{AssetId, TenantId, UnixTimeMillis};
use fleetiq_telemetry::{
    AcceptedMessageId, AcceptedPayload, ProtocolPackageId, ProtocolPackageRef,
    ProtocolPackageVersion,
};
use std::{
    io,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
fn work(frame_len: usize) -> ReplayWork {
    ReplayWork {
        message: AcceptedMessage::new(
            AcceptedMessageId::new("m1").unwrap(),
            TenantId::new("tenant").unwrap(),
            AssetId::new("device").unwrap(),
            ProtocolPackageRef::new(
                ProtocolPackageId::new("custom").unwrap(),
                ProtocolPackageVersion::new("1").unwrap(),
            ),
            UnixTimeMillis::new(1),
            AcceptedPayload::new(vec![1; frame_len]),
        ),
        context: ReplayContext {
            session: "session".into(),
            sequence: 1,
            digest: ProtocolArtifactDigest::from_sha256([0; 32]),
            world: ProtocolAdmissionWorld::Identity,
            execution: fleetiq_protocol_sdk::replay_wire::replay_fingerprint(),
            pre_state: vec![],
        },
    }
}
struct Repository {
    lease: Mutex<Option<ReplayLease>>,
    completed: AtomicBool,
    poison_called: AtomicBool,
    poisoned: AtomicBool,
    accept: bool,
}
impl ReplayRepository for Repository {
    type Error = io::Error;
    fn enqueue(
        &self,
        _: &PendingReplayWork,
    ) -> impl std::future::Future<Output = Result<Option<ReplayWork>, Self::Error>> + Send {
        std::future::ready(Err(io::Error::other("recovery never enqueues work")))
    }
    fn claim(
        &self,
    ) -> impl std::future::Future<Output = Result<Option<ReplayLease>, Self::Error>> + Send {
        std::future::ready(Ok(self.lease.lock().unwrap().take()))
    }
    fn complete(
        &self,
        lease: &ReplayLease,
        _: &DecodedObservationBatch,
        _: &[u8],
    ) -> impl std::future::Future<Output = Result<bool, Self::Error>> + Send {
        let accepted = self.accept && lease.generation == 1;
        self.completed.store(accepted, Ordering::SeqCst);
        std::future::ready(Ok(accepted))
    }
    fn poison(
        &self,
        lease: &ReplayLease,
    ) -> impl std::future::Future<Output = Result<bool, Self::Error>> + Send {
        let accepted = self.accept && lease.generation == 1;
        self.poison_called.store(true, Ordering::SeqCst);
        self.poisoned.store(accepted, Ordering::SeqCst);
        std::future::ready(Ok(accepted))
    }
}
struct Executor {
    mode: u8,
    dispatched: AtomicBool,
}
impl ReplayExecutor for Executor {
    fn execute(
        &self,
        _: &ReplayWork,
    ) -> impl std::future::Future<Output = Result<ReplayEffects, ReplayFailure>> + Send {
        self.dispatched.store(true, Ordering::SeqCst);
        std::future::ready(match self.mode {
            0 => Ok(ReplayEffects {
                outputs: vec![],
                state: vec![1],
            }),
            1 => Err(ReplayFailure::Rejected),
            2 => Err(ReplayFailure::Unavailable),
            _ => Ok(ReplayEffects {
                outputs: vec![],
                state: vec![0; REPLAY_STATE_LIMIT + 1],
            }),
        })
    }
}
#[tokio::test]
async fn worker_never_advances_on_rejection_unavailability_invalid_effects_or_lost_lease() {
    for (mode, accept, expected) in [
        (0, true, ReplayTick::Completed),
        (0, false, ReplayTick::LostLease),
        (1, true, ReplayTick::Poisoned),
        (1, false, ReplayTick::LostLease),
        (2, true, ReplayTick::Deferred),
        (3, true, ReplayTick::Poisoned),
        (3, false, ReplayTick::LostLease),
    ] {
        let repo = Repository {
            lease: Mutex::new(Some(ReplayLease {
                work: work(1),
                generation: 1,
            })),
            completed: AtomicBool::new(false),
            poison_called: AtomicBool::new(false),
            poisoned: AtomicBool::new(false),
            accept,
        };
        let executor = Executor {
            mode,
            dispatched: AtomicBool::new(false),
        };
        let worker = ReplayWorker::new(&repo, &executor);
        assert_eq!(worker.run_once().await.unwrap(), expected);
        assert_eq!(
            repo.completed.load(Ordering::SeqCst),
            expected == ReplayTick::Completed
        );
        assert_eq!(
            repo.poison_called.load(Ordering::SeqCst),
            matches!(mode, 1 | 3)
        );
        assert_eq!(
            repo.poisoned.load(Ordering::SeqCst),
            expected == ReplayTick::Poisoned
        );
        assert_eq!(worker.run_once().await.unwrap(), ReplayTick::Idle);
    }
}
#[tokio::test]
async fn worker_dispatches_only_nonempty_bounded_frames() {
    for (frame_len, expected) in [
        (0, ReplayTick::Poisoned),
        (1, ReplayTick::Completed),
        (REPLAY_FRAME_LIMIT, ReplayTick::Completed),
        (REPLAY_FRAME_LIMIT + 1, ReplayTick::Poisoned),
    ] {
        let repo = Repository {
            lease: Mutex::new(Some(ReplayLease {
                work: work(frame_len),
                generation: 1,
            })),
            completed: AtomicBool::new(false),
            poison_called: AtomicBool::new(false),
            poisoned: AtomicBool::new(false),
            accept: true,
        };
        let executor = Executor {
            mode: 0,
            dispatched: AtomicBool::new(false),
        };
        let tick = ReplayWorker::new(&repo, &executor)
            .run_once()
            .await
            .unwrap();
        assert_eq!(tick, expected, "frame length {frame_len}");
        assert_eq!(
            executor.dispatched.load(Ordering::SeqCst),
            expected == ReplayTick::Completed,
            "frame length {frame_len}"
        );
    }
}
#[test]
fn leased_batch_reuses_accepted_frame_bytes() {
    for frame_len in [128, REPLAY_FRAME_LIMIT] {
        let lease = ReplayLease {
            work: work(frame_len),
            generation: 1,
        };
        let (batch, _) = ReplayEffects {
            outputs: vec![],
            state: vec![1],
        }
        .batch(&lease.work)
        .unwrap();
        let accepted_bytes = lease.work.message().payload().as_bytes();
        let batch_bytes = batch.message().payload().as_bytes();
        assert_eq!(batch_bytes, accepted_bytes, "frame length {frame_len}");
        assert!(
            std::ptr::eq(batch_bytes, accepted_bytes),
            "expected the accepted buffer to be reused for frame length {frame_len}"
        );
    }
}

#[test]
fn replay_input_bounds_and_debug_do_not_expose_frame_or_state() {
    let mut w = work(1);
    assert!(w.validate().is_ok());
    assert!(!format!("{w:?}").contains("pre_state"));
    w.context.sequence = 0;
    assert!(w.validate().is_err());
    w.context.sequence = 1;
    w.context.pre_state = vec![9];
    assert!(w.validate().is_err());
}

mod lease_fencing;
