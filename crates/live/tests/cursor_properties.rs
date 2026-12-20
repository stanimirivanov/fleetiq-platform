//! Consumer progress on one authorized stream (ADRs 0008 and 0163).
#![cfg(test)]

use std::{error::Error, fmt};

use fleetiq_live::{
    ProjectionDelta, ProjectionRevision as Revision, ProjectionSnapshot, RevisionCursor,
    RevisionCursorError,
};
use hegel::{TestCase, generators as gs};
use property_support::settings;

#[path = "../../domain/tests/property_support/mod.rs"]
mod property_support;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Failed(u8);

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "application failed with code {}", self.0)
    }
}

impl Error for Failed {}

type Outcome = Result<(), Failed>;

#[derive(Clone, Debug)]
struct Delivery {
    base: u64,
    end: u64,
    changes: Vec<u8>,
}

#[derive(Debug)]
enum Action {
    Snapshot(u64, Vec<u8>),
    Resume,
    Deliver(Delivery, Outcome),
}

#[derive(Debug, PartialEq)]
struct Attempt {
    step: usize,
    changes: Vec<u8>,
    outcome: Outcome,
}

#[derive(Default)]
struct Model {
    revision: u64,
    items: Vec<u8>,
    attempts: Vec<Attempt>,
}

impl Model {
    // Only the input script determines the ledger, including failed attempts.
    fn deliver(
        &mut self,
        step: usize,
        input: &Delivery,
        outcome: Outcome,
    ) -> Result<(), RevisionCursorError<Failed>> {
        if input.base != self.revision {
            return Err(RevisionCursorError::RevisionMismatch {
                current: Revision::new(self.revision),
                delta_base: Revision::new(input.base),
            });
        }
        self.attempts.push(Attempt {
            step,
            changes: input.changes.clone(),
            outcome,
        });
        outcome.map_err(RevisionCursorError::ApplicationFailed)?;
        self.revision = input.end;
        self.items.extend_from_slice(&input.changes);
        Ok(())
    }
}

fn check_history(tc: &TestCase, initial: u64, actions: &[Action]) {
    tc.note(&format!("retained={initial}, actions={actions:?}"));
    let mut model = Model {
        revision: initial,
        ..Model::default()
    };
    let mut cursor = RevisionCursor::new(Revision::new(initial));
    let mut items = Vec::new();
    let mut attempts = Vec::new();
    assert_eq!(cursor.current().get(), initial);
    for (step, action) in actions.iter().enumerate() {
        match action {
            Action::Snapshot(revision, contents) => {
                model.revision = *revision;
                model.items.clone_from(contents);
                let snapshot = ProjectionSnapshot::new(Revision::new(*revision), contents.clone());
                cursor = RevisionCursor::from_snapshot(&snapshot);
                items = snapshot.into_items();
            }
            Action::Resume => cursor = RevisionCursor::new(cursor.current()),
            Action::Deliver(input, outcome) => {
                let expected = model.deliver(step, input, *outcome);
                match expected {
                    Ok(()) => tc.event("successful callback"),
                    Err(RevisionCursorError::ApplicationFailed(_)) => tc.event("failed callback"),
                    Err(RevisionCursorError::RevisionMismatch { .. }) => {
                        tc.event("skipped callback");
                    }
                }
                let delta = ProjectionDelta::new(
                    Revision::new(input.base),
                    Revision::new(input.end),
                    input.changes.clone(),
                )
                .unwrap();
                // Staging is the caller's responsibility. The attempt log survives rollback.
                let mut staged = items.clone();
                let actual = cursor.try_apply_delta(&delta, |changes| {
                    attempts.push(Attempt {
                        step,
                        changes: changes.to_vec(),
                        outcome: *outcome,
                    });
                    staged.extend_from_slice(changes);
                    *outcome
                });
                assert_eq!(attempts, model.attempts, "step {step}");
                assert_eq!(actual, expected, "step {step}");
                match actual {
                    Ok(()) => items = staged,
                    Err(error @ RevisionCursorError::ApplicationFailed(failure)) => {
                        assert_eq!(
                            error.source().unwrap().downcast_ref::<Failed>(),
                            Some(&failure)
                        );
                    }
                    Err(error @ RevisionCursorError::RevisionMismatch { .. }) => {
                        assert!(error.source().is_none());
                    }
                }
            }
        }
        assert_eq!(cursor.current().get(), model.revision, "step {step}");
        assert_eq!(items, model.items, "step {step}");
    }
}

fn payload(tc: &TestCase) -> Vec<u8> {
    tc.draw(gs::vecs(gs::integers::<u8>()).max_size(4))
}

fn outcome(tc: &TestCase) -> Outcome {
    if tc.draw(gs::booleans()) {
        Err(Failed(tc.draw(gs::integers::<u8>())))
    } else {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Apply,
    Retry,
    Duplicate,
    Gap,
    Stale,
    Snapshot,
    Resume,
}

// Construct only forward deltas, even when shrinking moves a step to MAX.
fn later(tc: &TestCase, base: u64) -> u64 {
    tc.draw(gs::sampled_from(vec![
        base + 1,
        base.saturating_add(5),
        u64::MAX,
        tc.draw(gs::integers::<u64>().min_value(base + 1)),
    ]))
}

fn history(tc: &TestCase, initial: u64) -> Vec<Action> {
    use Step::{Apply, Duplicate, Gap, Resume, Retry, Snapshot, Stale};
    let mut current = initial;
    let mut actions = Vec::new();
    if tc.draw(gs::booleans()) {
        actions.push(Action::Snapshot(initial, payload(tc)));
        tc.event("initial snapshot");
    }
    for _ in 0..tc.draw(gs::integers::<u8>().min_value(1).max_value(12)) {
        let mut choices = vec![Resume];
        if current > 0 {
            choices.push(Stale);
        }
        if current < u64::MAX {
            choices.extend([Apply, Retry, Duplicate, Snapshot]);
        }
        if current < u64::MAX - 1 {
            choices.push(Gap);
        }
        let step = tc.draw(gs::sampled_from(choices));
        tc.event(format!("step = {step:?}"));
        match step {
            Resume => actions.push(Action::Resume),
            Snapshot => {
                current = later(tc, current);
                actions.push(Action::Snapshot(current, payload(tc)));
            }
            Apply | Retry | Duplicate | Gap | Stale => {
                let base = match step {
                    Gap => current + 1,
                    Stale => tc.draw(gs::integers::<u64>().max_value(current - 1)),
                    _ => current,
                };
                let end = later(tc, base);
                if end < current {
                    tc.event("entirely stale");
                } else if base < current && current < end {
                    tc.event("overlapping revisions");
                }
                let changes = payload(tc);
                tc.event(format!("changes = {}", changes.len()));
                tc.event(format!("coalesced = {}", end - base > 1));
                let input = Delivery { base, end, changes };
                if matches!(step, Retry) {
                    actions.push(Action::Deliver(
                        input.clone(),
                        Err(Failed(tc.draw(gs::integers::<u8>()))),
                    ));
                }
                let result = if matches!(step, Retry | Duplicate) {
                    Ok(())
                } else {
                    outcome(tc)
                };
                if base == current && result.is_ok() {
                    current = end;
                }
                actions.push(Action::Deliver(input.clone(), result));
                if matches!(step, Duplicate) {
                    actions.push(Action::Deliver(input, outcome(tc)));
                }
            }
        }
    }
    actions
}

/// Detect premature advancement, consecutive-only guards and callbacks on mismatches.
/// Draw retained revisions, later snapshots and ordered deliveries with explicit outcomes.
/// Compare the public cursor, typed result, callback ledger and committed items after
/// each step with the raw script. From 4, failing 4→7 then retrying successfully
/// logs two attempts and commits once. A duplicate logs nothing and leaves 7 intact.
#[hegel::test(settings())]
fn only_successful_matching_deliveries_advance_the_cursor(tc: TestCase) {
    let initial = tc.draw(gs::sampled_from(vec![
        0,
        1,
        u64::MAX - 1,
        u64::MAX,
        tc.draw(gs::integers::<u64>()),
    ]));
    tc.event(format!(
        "initial = {}",
        match initial {
            0 => "zero",
            u64::MAX => "maximum",
            n if n == u64::MAX - 1 => "penultimate",
            _ => "interior",
        }
    ));
    check_history(&tc, initial, &history(&tc, initial));
}
