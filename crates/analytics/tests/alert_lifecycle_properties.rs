//! Evidence histories through the public alert lifecycle checkpoint boundary.
#![cfg(test)]

#[path = "../../domain/tests/property_support/mod.rs"]
mod property_support;

use hegel::{TestCase, generators as gs};
use property_support::settings;

use fleetiq_analytics::{
    AlertCondition::{self, Matched, Missing, NotMatched},
    AlertLifecycle, AlertPhase,
};
use fleetiq_domain::UnixTimeMillis as Time;

#[test]
fn resumed_false_evidence_restarts_clearing_even_without_a_gap() {
    let firing = AlertLifecycle::empty()
        .advance(Matched, Time::new(0), Time::new(1), 0, 2, false)
        .unwrap();
    let clearing = firing
        .advance(NotMatched, Time::new(1), Time::new(2), 0, 2, false)
        .unwrap();
    assert_eq!(clearing.candidate_since(), Some(Time::new(2)));
    let resumed = clearing
        .advance(NotMatched, Time::new(2), Time::new(4), 0, 2, true)
        .unwrap();
    assert_eq!(resumed.phase(), AlertPhase::Firing);
    assert_eq!(resumed.candidate_since(), Some(Time::new(4)));
    assert_eq!(resumed.last_event(), Some(Time::new(4)));
}

#[test]
fn checkpoints_require_ordered_candidates_and_evidence_for_nonempty_phases() {
    use AlertPhase::{Firing, Pending, Resolved};
    let end = Some(Time::new(1));
    assert_eq!(AlertLifecycle::restore(Pending, None, end), None);
    assert_eq!(AlertLifecycle::restore(Firing, None, None), None);
    assert_eq!(AlertLifecycle::restore(Resolved, end, end), None);
    assert_eq!(
        AlertLifecycle::restore(Firing, Some(Time::new(2)), end),
        None
    );
    let pending = AlertLifecycle::restore(Pending, end, end).unwrap();
    assert_eq!(pending.candidate_since(), end);
    assert_eq!(pending.last_event(), end);
}

#[derive(Clone, Copy, Debug)]
struct Action {
    evidence: AlertCondition,
    start: i64,
    end: i64,
    resumed: bool,
    hold: u32,
    resolve: u32,
}

impl Action {
    fn apply(self, state: AlertLifecycle) -> Option<AlertLifecycle> {
        state.advance(
            self.evidence,
            Time::new(self.start),
            Time::new(self.end),
            self.hold,
            self.resolve,
            self.resumed,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Checkpoint(AlertPhase, Option<i64>, Option<i64>);

impl Checkpoint {
    fn observe(state: AlertLifecycle) -> Self {
        Self(
            state.phase(),
            state.candidate_since().map(Time::get),
            state.last_event().map(Time::get),
        )
    }
}

// Re-read the accepted evidence backwards. A candidate is a property of the
// trailing run, independent of the candidate saved in any earlier checkpoint.
fn run_start(accepted: &[Action]) -> i64 {
    let last = accepted.last().unwrap();
    let mut first = last;
    for prior in accepted.iter().rev().skip(1) {
        if first.resumed || prior.end < first.start || prior.evidence != last.evidence {
            break;
        }
        first = prior;
    }
    first.end
}

fn expected(accepted: &[Action], phase: AlertPhase) -> Checkpoint {
    use AlertPhase::{Firing, Inactive, Pending, Resolved};
    let last = accepted.last().unwrap();
    let first = run_start(accepted);
    let elapsed = i128::from(last.end) - i128::from(first);
    let since = Some(first);
    let (phase, candidate) = match last.evidence {
        NotMatched if phase == Firing && elapsed >= i128::from(last.resolve) => (Resolved, None),
        NotMatched if phase == Firing => (Firing, since),
        Matched if phase == Firing || elapsed >= i128::from(last.hold) => (Firing, None),
        Matched => (Pending, since),
        Missing | NotMatched if phase == Pending => (Inactive, None),
        Missing | NotMatched => (phase, None),
    };
    Checkpoint(phase, candidate, Some(last.end))
}

fn check(tc: &TestCase, actions: &[Action], rejected: Option<usize>) {
    tc.note(&format!("{actions:?}"));
    let mut accepted = Vec::new();
    let mut model = Checkpoint(AlertPhase::Inactive, None, None);
    let empty = AlertLifecycle::restore(AlertPhase::Inactive, None, None).unwrap();
    assert_eq!(Checkpoint::observe(empty), model);
    let mut paths = vec![AlertLifecycle::empty(), empty];
    for (index, action) in actions.iter().enumerate() {
        let valid = rejected != Some(index);
        if valid {
            accepted.push(*action);
            model = expected(&accepted, model.0);
        }
        for state in &mut paths {
            let result = action.apply(*state);
            assert_eq!(result.is_some(), valid, "step {index}: {action:?}");
            *state = result.unwrap_or(*state);
            assert_eq!(Checkpoint::observe(*state), model, "{action:?}");
        }
        let state = *paths.first().unwrap();
        let restored =
            AlertLifecycle::restore(state.phase(), state.candidate_since(), state.last_event())
                .expect("reachable checkpoint");
        assert_eq!(Checkpoint::observe(restored), model);
        paths.push(restored);
    }
}

/// Swapping the two timers or counting window width can fire or clear early.
/// Draw distinct durations and challenge either timer just below, at or above
/// its threshold, varying overlap, gaps, resumption and missing evidence.
/// Compare phase, candidate and last event on every live and restored path
/// with the trailing evidence run. With hold 0 and resolve 3, a match at 1
/// and false ends 2 and 5 resolve at 5. A gap before 5 keeps firing since 5
/// starts a fresh clearing run.
#[hegel::test(settings())]
fn only_uninterrupted_evidence_satisfies_the_relevant_timer(tc: TestCase) {
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Continuity {
        Touch,
        Overlap,
        Gap,
        Resume,
        Missing,
    }

    let clearing = tc.draw(gs::booleans());
    let timer = tc.draw(gs::integers::<u32>().max_value(8));
    let other = (timer + tc.draw(gs::integers::<u32>().min_value(1).max_value(8))) % 9;
    let (hold, resolve) = if clearing {
        (other, timer)
    } else {
        (timer, other)
    };
    let origin = tc.draw(gs::sampled_from(vec![i64::MIN + 4, -4, i64::MAX - 32]));
    let mut actions = Vec::new();
    let mut end = origin;
    if clearing {
        let matched = Action {
            evidence: Matched,
            start: end - 1,
            end,
            resumed: false,
            hold,
            resolve,
        };
        actions.push(matched);
        if hold > 0 {
            actions.push(Action {
                start: end,
                end: end + i64::from(hold),
                ..matched
            });
            end += i64::from(hold);
        }
        end += 1;
    }
    let first = Action {
        evidence: if clearing { NotMatched } else { Matched },
        start: end - 1,
        end,
        resumed: false,
        hold,
        resolve,
    };
    actions.push(first);
    let delta =
        (i64::from(timer) + tc.draw(gs::integers::<i64>().min_value(-1).max_value(1))).max(1);
    let mode = tc.draw(gs::sampled_from(vec![
        Continuity::Touch,
        Continuity::Overlap,
        Continuity::Gap,
        Continuity::Resume,
        Continuity::Missing,
    ]));
    let mut next = Action {
        start: end,
        end: end + delta,
        ..first
    };
    match mode {
        Continuity::Touch | Continuity::Overlap if delta > 1 => {
            actions.push(Action {
                start: end,
                end: end + 1,
                ..first
            });
            next.start += i64::from(mode == Continuity::Touch);
        }
        Continuity::Touch => {}
        Continuity::Overlap => next.start -= 1,
        Continuity::Gap => {
            next.start += 1;
            next.end = next.end.max(next.start + 1);
        }
        Continuity::Resume => next.resumed = true,
        Continuity::Missing => {
            actions.push(Action {
                evidence: Missing,
                start: end,
                end: end + 1,
                ..first
            });
            next.start += 1;
            next.end += 1;
        }
    }
    actions.push(next);
    tc.event(format!(
        "three consecutive ends = {}",
        delta > 1 && matches!(mode, Continuity::Touch | Continuity::Overlap)
    ));
    tc.event(format!("clearing = {clearing}"));
    tc.event(match mode {
        Continuity::Touch => "continuity = touch",
        Continuity::Overlap => "continuity = overlap",
        Continuity::Gap => "continuity = gap",
        Continuity::Resume => "continuity = resume",
        Continuity::Missing => "continuity = missing",
    });
    tc.event(format!("zero timer = {}", timer == 0));
    tc.event(format!(
        "elapsed vs timer = {:?}",
        (next.end - run_start(&actions)).cmp(&i64::from(timer))
    ));
    check(&tc, &actions, None);
}

/// An equal or older end, malformed window or excessive timer must return
/// None even after recovery. Insert one such action into a generated history
/// of overlapping or touching windows. Omit it from the evidence run and
/// check every later phase, candidate and last event, including after restore.
/// With hold 2, matches ending at 1 and 3 still fire at 3 when separated by
/// a rejected missing window ending at 1.
#[hegel::test(settings())]
fn rejected_evidence_cannot_change_a_checkpoint_or_its_continuation(tc: TestCase) {
    const WEEK: u32 = 604_800_000;
    let hold = tc.draw(gs::sampled_from(vec![0, 1, 2, 4, WEEK]));
    let resolve = if hold == 2 { WEEK } else { 2 };
    let length = tc.draw(gs::integers::<usize>().min_value(2).max_value(12));
    let index = tc.draw(gs::integers::<usize>().min_value(1).max_value(length - 1));
    let mut actions = Vec::new();
    let mut last = -3;
    for position in 0..length {
        let evidence = tc.draw(gs::sampled_from(vec![Matched, NotMatched, Missing]));
        let previous = last;
        last += tc.draw(gs::integers::<i64>().min_value(1).max_value(3));
        let start = if position == 0 && tc.draw(gs::booleans()) {
            last - i64::from(WEEK)
        } else {
            previous - tc.draw(gs::integers::<i64>().min_value(0).max_value(3))
        };
        actions.push(Action {
            evidence,
            start,
            end: last,
            hold,
            resolve,
            resumed: false,
        });
    }
    let previous = actions.get(index - 1).unwrap().end;
    let invalid = Action {
        start: previous,
        end: previous + 1,
        evidence: tc.draw(gs::sampled_from(vec![Matched, NotMatched, Missing])),
        resumed: tc.draw(gs::booleans()),
        hold,
        resolve,
    };
    let (reason, action) = tc.draw(gs::sampled_from(vec![
        (
            "duplicate",
            Action {
                start: previous - 1,
                end: previous,
                ..invalid
            },
        ),
        (
            "late",
            Action {
                start: previous - 2,
                end: previous - 1,
                ..invalid
            },
        ),
        (
            "empty",
            Action {
                start: invalid.end,
                ..invalid
            },
        ),
        (
            "reversed",
            Action {
                start: invalid.end + 1,
                ..invalid
            },
        ),
        (
            "too long",
            Action {
                start: previous - i64::from(WEEK),
                ..invalid
            },
        ),
        (
            "hold",
            Action {
                hold: WEEK + 1,
                ..invalid
            },
        ),
        (
            "resolve",
            Action {
                resolve: WEEK + 1,
                ..invalid
            },
        ),
    ]));
    tc.event(format!("rejected = {reason}"));
    tc.event(format!("week hold = {}", hold == WEEK));
    tc.event(format!("week resolve = {}", resolve == WEEK));
    tc.event(format!("accepted length = {length}"));
    actions.insert(index, action);
    check(&tc, &actions, Some(index));
}
