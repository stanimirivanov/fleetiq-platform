//! Single-turn schedules. One poll parks each worker in execution, the next releases it.
use super::*;
use std::{
    future::ready,
    pin::pin,
    task::{Context, Poll, Waker},
};

#[derive(Clone, Debug, Default, PartialEq)]
struct Snapshot {
    generation: i64,
    deadline: u32,
    poisoned: bool,
    commits: Vec<(DecodedObservationBatch, Vec<u8>)>,
}

#[derive(Default)]
struct Turn {
    now: u32,
    locked: bool,
    durable: Snapshot,
    poison_attempts: Vec<i64>,
    completion_attempts: Vec<i64>,
}

impl Turn {
    fn owns(&self, lease: &ReplayLease) -> bool {
        self.durable.generation == lease.generation
            && self.now < self.durable.deadline
            && !self.durable.poisoned
            && self.durable.commits.is_empty()
            && !self.locked
    }
}

#[derive(Default)]
struct Queue(Mutex<Turn>);

impl Queue {
    fn snapshot(&self) -> Snapshot {
        self.0.lock().unwrap().durable.clone()
    }

    fn expire(&self) {
        let mut turn = self.0.lock().unwrap();
        turn.now = turn.durable.deadline;
    }
}

// Dropping a parked completion rolls back its simulated row lock.
struct Publication<'a>(&'a Mutex<Turn>);

impl Drop for Publication<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().locked = false;
    }
}

impl ReplayRepository for Queue {
    type Error = io::Error;

    fn enqueue(
        &self,
        _: &PendingReplayWork,
    ) -> impl Future<Output = io::Result<Option<ReplayWork>>> + Send {
        ready(Err(io::Error::other("recovery never enqueues")))
    }

    fn claim(&self) -> impl Future<Output = io::Result<Option<ReplayLease>>> + Send {
        let mut turn = self.0.lock().unwrap();
        if turn.locked
            || turn.now < turn.durable.deadline
            || turn.durable.poisoned
            || !turn.durable.commits.is_empty()
        {
            return ready(Ok(None));
        }
        turn.durable.generation += 1;
        turn.durable.deadline = turn.now + 30;
        ready(Ok(Some(ReplayLease {
            work: work(1),
            generation: turn.durable.generation,
        })))
    }

    fn poison(&self, lease: &ReplayLease) -> impl Future<Output = io::Result<bool>> + Send {
        assert_eq!(lease.work, work(1));
        let mut turn = self.0.lock().unwrap();
        turn.poison_attempts.push(lease.generation);
        if !turn.owns(lease) {
            return ready(Ok(false));
        }
        turn.durable.poisoned = true;
        ready(Ok(true))
    }

    async fn complete(
        &self,
        lease: &ReplayLease,
        batch: &DecodedObservationBatch,
        state: &[u8],
    ) -> io::Result<bool> {
        assert_eq!(lease.work, work(1));
        {
            let mut turn = self.0.lock().unwrap();
            turn.completion_attempts.push(lease.generation);
            if let Some((saved, receipt)) = turn.durable.commits.first() {
                return Ok(turn.durable.generation == lease.generation
                    && saved == batch
                    && receipt == state);
            }
            if !turn.owns(lease) {
                return Ok(false);
            }
            turn.locked = true;
        }
        let _publication = Publication(&self.0);
        // Expose the point after ownership validation but before atomic publication.
        tokio::task::yield_now().await;
        let mut turn = self.0.lock().unwrap();
        turn.durable.commits.push((batch.clone(), state.to_vec()));
        Ok(true)
    }
}

#[derive(Debug, Clone, Copy)]
enum Evidence {
    Unavailable,
    Rejected,
    Invalid,
    Valid,
}

fn valid() -> ReplayEffects {
    ReplayEffects {
        outputs: vec![],
        state: vec![1],
    }
}

impl ReplayExecutor for Evidence {
    async fn execute(&self, input: &ReplayWork) -> Result<ReplayEffects, ReplayFailure> {
        assert_eq!(*input, work(1));
        tokio::task::yield_now().await;
        match self {
            Self::Unavailable => Err(ReplayFailure::Unavailable),
            Self::Rejected => Err(ReplayFailure::Rejected),
            Self::Invalid => Ok(ReplayEffects {
                outputs: vec![],
                state: vec![0; REPLAY_STATE_LIMIT + 1],
            }),
            Self::Valid => Ok(valid()),
        }
    }
}

fn step<T>(future: std::pin::Pin<&mut (impl Future<Output = io::Result<T>> + ?Sized)>) -> Poll<T> {
    future
        .poll(&mut Context::from_waker(Waker::noop()))
        .map(Result::unwrap)
}

#[derive(Clone, Copy, Debug)]
enum Order {
    StaleFirst,
    WinnerFirst,
}

fn race(evidence: Evidence, order: Order) {
    let queue = Queue::default();
    let a = ReplayWorker::new(&queue, &evidence);
    let b = ReplayWorker::new(&queue, &Evidence::Valid);
    let mut stale = pin!(a.run_once());
    let mut winner = pin!(b.run_once());
    assert!(step(stale.as_mut()).is_pending());
    assert_eq!(queue.snapshot().generation, 1);
    assert_eq!(step(pin!(b.run_once())), Poll::Ready(ReplayTick::Idle));
    queue.expire();
    assert!(step(winner.as_mut()).is_pending());
    assert_eq!(
        queue.snapshot(),
        Snapshot {
            generation: 2,
            deadline: 60,
            ..Snapshot::default()
        }
    );
    let mut finish = || {
        assert!(step(winner.as_mut()).is_pending());
        let Poll::Ready(tick) = step(winner.as_mut()) else {
            panic!("winner remained parked")
        };
        assert_eq!(tick, ReplayTick::Completed);
        assert_eq!(queue.snapshot().commits, [valid().batch(&work(1)).unwrap()]);
        tick
    };
    let mut reject = || {
        let before = queue.snapshot();
        let Poll::Ready(tick) = step(stale.as_mut()) else {
            panic!("stale remained parked")
        };
        assert_eq!(tick, ReplayTick::LostLease);
        assert_eq!(queue.snapshot(), before);
        tick
    };
    let (a_tick, b_tick) = match order {
        Order::StaleFirst => (reject(), finish()),
        Order::WinnerFirst => {
            let committed = finish();
            (reject(), committed)
        }
    };
    assert_eq!(step(pin!(b.run_once())), Poll::Ready(ReplayTick::Idle));
    let turn = queue.0.lock().unwrap();
    assert_eq!(turn.poison_attempts, [1]);
    assert_eq!(turn.completion_attempts, [2]);
    assert!(!turn.durable.poisoned);
    println!(
        "replay-fence {evidence:?} {order:?} generation={} a={a_tick:?} b={b_tick:?} checkpoint={}",
        turn.durable.generation,
        turn.durable.commits.len()
    );
}

#[test]
fn stale_rejection_before_commit_returns_lost_lease() {
    race(Evidence::Rejected, Order::StaleFirst);
}
#[test]
fn stale_rejection_after_commit_returns_lost_lease() {
    race(Evidence::Rejected, Order::WinnerFirst);
}
#[test]
fn stale_invalid_effects_before_commit_returns_lost_lease() {
    race(Evidence::Invalid, Order::StaleFirst);
}
#[test]
fn stale_invalid_effects_after_commit_returns_lost_lease() {
    race(Evidence::Invalid, Order::WinnerFirst);
}

#[test]
fn current_rejection_quarantines_without_advancing() {
    let queue = Queue::default();
    let worker = ReplayWorker::new(&queue, &Evidence::Rejected);
    let mut run = pin!(worker.run_once());
    assert!(step(run.as_mut()).is_pending());
    let mut expected = queue.snapshot();
    expected.poisoned = true;
    assert_eq!(step(run.as_mut()), Poll::Ready(ReplayTick::Poisoned));
    assert_eq!(queue.snapshot(), expected);
    queue.expire();
    assert_eq!(step(pin!(worker.run_once())), Poll::Ready(ReplayTick::Idle));
    let turn = queue.0.lock().unwrap();
    assert_eq!(turn.poison_attempts, [1]);
    assert_eq!(turn.completion_attempts, [] as [i64; 0]);
}

#[test]
fn lock_before_expiry_preserves_completion_and_exact_retry() {
    let queue = Queue::default();
    let worker = ReplayWorker::new(&queue, &Evidence::Valid);
    let mut run = pin!(worker.run_once());
    assert!(step(run.as_mut()).is_pending());
    assert!(step(run.as_mut()).is_pending());
    assert!(queue.0.lock().unwrap().locked);
    queue.expire();
    let before = queue.snapshot();
    assert_eq!(step(pin!(worker.run_once())), Poll::Ready(ReplayTick::Idle));
    assert_eq!(queue.snapshot(), before);
    assert_eq!(step(run.as_mut()), Poll::Ready(ReplayTick::Completed));
    let lease = ReplayLease {
        work: work(1),
        generation: 1,
    };
    let (batch, state) = valid().batch(&lease.work).unwrap();
    let committed = queue.snapshot();
    assert_eq!(committed.commits, [(batch.clone(), state.clone())]);
    assert_eq!(
        step(pin!(queue.complete(&lease, &batch, &state))),
        Poll::Ready(true)
    );
    assert_eq!(
        step(pin!(queue.complete(&lease, &batch, &[2]))),
        Poll::Ready(false)
    );
    assert_eq!(queue.snapshot(), committed);
}

#[test]
fn cancelled_publication_releases_lock_for_recovery_after_expiry() {
    let queue = Queue::default();
    let worker = ReplayWorker::new(&queue, &Evidence::Valid);
    {
        let mut run = pin!(worker.run_once());
        assert!(step(run.as_mut()).is_pending());
        assert!(step(run.as_mut()).is_pending());
        assert!(queue.0.lock().unwrap().locked);
    }
    assert!(!queue.0.lock().unwrap().locked);
    assert_eq!(
        queue.snapshot(),
        Snapshot {
            generation: 1,
            deadline: 30,
            ..Snapshot::default()
        }
    );
    assert_eq!(step(pin!(worker.run_once())), Poll::Ready(ReplayTick::Idle));
    queue.expire();
    let mut recovery = pin!(worker.run_once());
    assert!(step(recovery.as_mut()).is_pending());
    assert!(step(recovery.as_mut()).is_pending());
    assert_eq!(step(recovery.as_mut()), Poll::Ready(ReplayTick::Completed));
    assert_eq!(queue.snapshot().generation, 2);
    assert_eq!(queue.snapshot().commits, [valid().batch(&work(1)).unwrap()]);
}

mod histories;
