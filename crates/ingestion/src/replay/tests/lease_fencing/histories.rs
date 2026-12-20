//! Two concurrent turns followed by a bounded recovery and a terminal probe.
use super::*;
use hegel::{TestCase, generators as gs};
use std::{collections::BTreeMap, pin::Pin};

#[path = "../../../../../domain/tests/property_support/mod.rs"]
mod property_support;
use property_support::settings;

// Keep the model's lease independent of the queue's implementation.
const LEASE_SECONDS: u32 = 30;
const JUST_BEFORE_EXPIRY_SECONDS: u32 = LEASE_SECONDS - 1;
const JUST_AFTER_EXPIRY_SECONDS: u32 = LEASE_SECONDS + 1;

// Each symbol names one invocation, never a concrete generation. Recovery and
// Probe reuse the two workers only after both initial invocations have drained.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Claim {
    A,
    B,
    Recovery,
    Probe,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Start(Claim, Evidence),
    /// Move the logical clock forward by this many seconds.
    Advance(u32),
    Resume(Claim),
    Cancel(Claim),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Outcome {
    Advanced,
    Blocked,
    Cancelled,
    Parked,
    Tick(ReplayTick),
}

type Run<'a> = Pin<Box<dyn Future<Output = io::Result<ReplayTick>> + 'a>>;

fn drive<'a>(queue: &'a Queue, runs: &mut BTreeMap<Claim, Run<'a>>, action: Action) -> Outcome {
    let claim = match action {
        Action::Advance(delta) => {
            queue.0.lock().unwrap().now += delta;
            return Outcome::Advanced;
        }
        Action::Cancel(id) => {
            return if runs.remove(&id).is_some() {
                Outcome::Cancelled
            } else {
                Outcome::Blocked
            };
        }
        Action::Start(id, evidence) => {
            let run = async move { ReplayWorker::new(queue, &evidence).run_once().await };
            assert!(runs.insert(id, Box::pin(run)).is_none());
            id
        }
        Action::Resume(id) => id,
    };
    let Some(run) = runs.get_mut(&claim) else {
        return Outcome::Blocked;
    };
    match step(run.as_mut()) {
        Poll::Pending => Outcome::Parked,
        Poll::Ready(tick) => {
            runs.remove(&claim);
            Outcome::Tick(tick)
        }
    }
}

#[derive(Default, Debug, PartialEq)]
struct Observation {
    now: u32,
    durable: Snapshot,
    locked: bool,
    poison: Vec<i64>,
    complete: Vec<i64>,
}

impl Observation {
    fn read(queue: &Queue) -> Self {
        let turn = queue.0.lock().unwrap();
        Self {
            now: turn.now,
            durable: turn.durable.clone(),
            locked: turn.locked,
            poison: turn.poison_attempts.clone(),
            complete: turn.completion_attempts.clone(),
        }
    }
}

#[derive(Default, PartialEq)]
enum Ownership {
    #[default]
    Available,
    Held(Claim),
    Publishing(Claim),
    Terminal,
}

#[derive(Default)]
struct Model {
    ownership: Ownership,
    executing: BTreeMap<Claim, (i64, Evidence)>,
    expected: Observation,
}

impl Model {
    fn apply(&mut self, action: Action) -> Outcome {
        use Outcome::{Advanced, Blocked, Cancelled, Parked, Tick};
        use Ownership::{Available, Held, Publishing, Terminal};
        let state = &mut self.expected;
        match action {
            Action::Advance(delta) => {
                state.now += delta;
                if matches!(self.ownership, Held(_)) && state.now >= state.durable.deadline {
                    self.ownership = Available;
                }
                Advanced
            }
            Action::Start(id, evidence) => {
                if self.ownership != Available {
                    return Tick(ReplayTick::Idle);
                }
                state.durable.generation += 1;
                state.durable.deadline = state.now + LEASE_SECONDS;
                self.ownership = Held(id);
                self.executing
                    .insert(id, (state.durable.generation, evidence));
                Parked
            }
            Action::Cancel(id) if self.ownership == Publishing(id) => {
                state.locked = false;
                self.ownership = if state.now >= state.durable.deadline {
                    Available
                } else {
                    Held(id)
                };
                Cancelled
            }
            Action::Cancel(id) => {
                if self.executing.remove(&id).is_some() {
                    Cancelled
                } else {
                    Blocked
                }
            }
            Action::Resume(id) if self.ownership == Publishing(id) => {
                let batch = DecodedObservationBatch::new(work(1).message, vec![]).unwrap();
                state.durable.commits.push((batch, vec![1]));
                state.locked = false;
                self.ownership = Terminal;
                Tick(ReplayTick::Completed)
            }
            Action::Resume(id) => {
                let Some((generation, evidence)) = self.executing.remove(&id) else {
                    return Blocked;
                };
                match evidence {
                    Evidence::Unavailable => Tick(ReplayTick::Deferred),
                    Evidence::Rejected | Evidence::Invalid => {
                        state.poison.push(generation);
                        if self.ownership != Held(id) {
                            return Tick(ReplayTick::LostLease);
                        }
                        self.ownership = Terminal;
                        state.durable.poisoned = true;
                        Tick(ReplayTick::Poisoned)
                    }
                    Evidence::Valid => {
                        state.complete.push(generation);
                        if self.ownership != Held(id) {
                            return Tick(ReplayTick::LostLease);
                        }
                        self.ownership = Publishing(id);
                        state.locked = true;
                        Parked
                    }
                }
            }
        }
    }
}

fn schedule(tc: &TestCase) -> Vec<Action> {
    use Action::{Advance, Cancel, Resume, Start};
    use Claim::{A, B, Probe, Recovery};
    use Evidence::{Invalid, Rejected, Unavailable, Valid};
    // Bias towards two valid completions racing with identical receipts.
    let evidence = || {
        if tc.draw(gs::booleans()) {
            tc.draw(gs::sampled_from(vec![Rejected, Invalid, Unavailable]))
        } else {
            Valid
        }
    };
    let delta = tc.draw(gs::sampled_from(vec![
        LEASE_SECONDS,
        JUST_BEFORE_EXPIRY_SECONDS,
        JUST_AFTER_EXPIRY_SECONDS,
        0,
        1,
    ]));
    let mut actions = vec![Start(A, evidence()), Advance(delta)];
    let interference = || {
        tc.draw(
            gs::vecs(gs::sampled_from(vec![
                Resume(A),
                Resume(B),
                Cancel(A),
                Cancel(B),
                Advance(1),
                Advance(JUST_BEFORE_EXPIRY_SECONDS),
                Advance(LEASE_SECONDS),
                Advance(JUST_AFTER_EXPIRY_SECONDS),
            ]))
            .max_size(4),
        )
    };
    let peer = Start(B, evidence());
    match tc.draw(gs::integers::<u8>().max_value(4)) {
        0 => actions.push(peer),
        1 => actions.extend([Resume(A), Cancel(A), peer]),
        2 => actions.extend([Resume(A), Advance(LEASE_SECONDS), peer]),
        _ => {
            actions.extend(interference());
            actions.push(peer);
            actions.extend(interference());
        }
    }
    let order = if tc.draw(gs::booleans()) {
        [A, B]
    } else {
        [B, A]
    };
    for id in order {
        actions.extend([Resume(id), Resume(id)]);
    }
    actions.extend([
        Advance(LEASE_SECONDS),
        Start(Recovery, Valid),
        Resume(Recovery),
        Resume(Recovery),
        Advance(LEASE_SECONDS),
        Start(Probe, Valid),
    ]);
    actions
}

/// Detect stale writes and false success, including retries with matching receipts.
/// Generate two workers' executor results, clock jumps, polls and cancellations.
/// Compare public ticks, repository calls and durable effects with symbolic ownership
/// after each step. A valid A resumed after B reclaims at expiry and commits must
/// return `LostLease`, leaving exactly one generation-2 checkpoint.
#[hegel::test(settings())]
fn only_the_current_lease_can_publish_or_quarantine_and_recovery_makes_progress(tc: TestCase) {
    let actions = schedule(&tc);
    tc.note(&format!("schedule = {actions:?}"));
    let queue = Queue::default();
    let mut runs = BTreeMap::new();
    let mut model = Model::default();
    for (index, action) in actions.iter().copied().enumerate() {
        let was_locked = model.expected.locked;
        let expected = model.apply(action);
        let actual = drive(&queue, &mut runs, action);
        let observed = Observation::read(&queue);
        tc.note(&format!(
            "step {}: {action:?} => {actual:?} {observed:?}",
            index + 1
        ));
        assert_eq!(
            (actual, &observed),
            (expected, &model.expected),
            "first divergence at step {}: {action:?}; prefix = {:?}; replay = {:?}",
            index + 1,
            &actions[..=index],
            settings()
        );
        if matches!(action, Action::Start(Claim::B, _))
            && was_locked
            && observed.now >= observed.durable.deadline
        {
            tc.event("expired lock excludes peer");
        }
        if actual == Outcome::Cancelled && was_locked && !observed.locked {
            tc.event("cancelled publication");
        }
        if actual == Outcome::Tick(ReplayTick::LostLease)
            && !observed.durable.commits.is_empty()
            && observed.complete.len() == 2
        {
            tc.event("stale matching receipt");
        }
        if matches!(action, Action::Start(Claim::Recovery, _)) && actual == Outcome::Parked {
            tc.event("recovery claimed");
        }
        tc.event(format!("action = {action:?}"));
        tc.event(format!("outcome = {actual:?}"));
    }
    assert!(runs.is_empty());
    assert!(model.ownership == Ownership::Terminal);
}
