//! Reconcile decisive observations in acquisition order. Delivery order
//! decides only which alarm numbers have already been assigned.
use super::{Alarm, Decision, Rule, Transition, Winners, time::Point};
use crate::{BatteryEvidence, TelemetryDelivery, battery::Value};
use std::{
    collections::BTreeMap,
    ops::Bound::{Excluded, Included},
};

struct Evidence {
    decision: Decision,
    value: Value,
    quality: super::TimeQuality,
    live: bool,
    published: Option<u32>,
}

#[derive(Default)]
pub(super) struct Timeline {
    rules: BTreeMap<Rule, BTreeMap<Point, Evidence>>,
    newest: Option<Point>,
    closed: BTreeMap<(Rule, Point), Point>,
    pub(super) open: BTreeMap<Rule, (Point, Alarm)>,
    last_aid: u32,
    count: usize,
}

impl Timeline {
    pub(super) fn check_capacity(&self, batch: &BatteryEvidence<'_>) -> Result<(), super::Error> {
        // Check the whole batch before mutation. The observation bound
        // also keeps every allocated alarm number representable.
        let additions: usize = batch
            .samples()
            .iter()
            .map(|s| Rule::decisions(s).count())
            .sum();
        if self.count + additions > 65_536 {
            return Err(super::Error::Capacity);
        }
        Ok(())
    }

    pub(super) fn observe(
        &mut self,
        batch: &BatteryEvidence<'_>,
        time: super::time::Time,
        winners: &Winners,
    ) -> Vec<Alarm> {
        let latest = batch
            .frames()
            .iter()
            .enumerate()
            .map(|(i, f)| time.point(i, f.offset_ms))
            .max();
        for sample in batch.samples() {
            let at = time.point(sample.frame, sample.offset_ms);
            let Some(value) = sample.reading.value() else {
                continue;
            };
            for (rule, decision) in Rule::decisions(sample) {
                let older = Some(at) < self.newest;
                // A late sample inside an already visible episode cannot
                // revoke that episode or split it into two new alarms.
                if older && self.already_published(rule, at) {
                    continue;
                }
                self.rules.entry(rule).or_default().insert(
                    at,
                    Evidence {
                        decision,
                        value: value.clone(),
                        quality: time.quality,
                        live: !older && batch.delivery() != TelemetryDelivery::History,
                        published: None,
                    },
                );
                self.count += 1;
            }
        }
        let changes = self.reconcile(winners);
        self.newest = self.newest.max(latest);
        changes
    }

    // A position-only or unrelated batch can close a T gap.
    pub(super) fn reconcile(&mut self, winners: &Winners) -> Vec<Alarm> {
        let mut episodes = Vec::new();
        for (&rule, trail) in &self.rules {
            let mut active: Option<Episode> = None;
            for (&at, evidence) in trail {
                // Until confirmed live, a missing position can hide a
                // clear. Leave the prefix pending and evaluate the suffix
                // independently, including any decisive live activation.
                if active
                    .as_ref()
                    .is_some_and(|run| !run.live && !connected(winners, run.last, at))
                {
                    active = None;
                }
                if evidence.decision == Decision::Clear {
                    if let Some(mut run) = active.take() {
                        run.end = Some(at);
                        episodes.push(run);
                    }
                    continue;
                }
                if evidence.decision == Decision::Activate {
                    active.get_or_insert(Episode::new(at, rule));
                }
                if let Some(run) = &mut active {
                    run.last = at;
                    run.live |= evidence.live;
                    run.published = run.published.or(evidence.published);
                }
            }
            if let Some(run) = active {
                episodes.push(run);
            }
        }
        self.publish(episodes)
    }

    fn already_published(&self, rule: Rule, at: Point) -> bool {
        self.open.get(&rule).is_some_and(|(start, _)| at >= *start)
            || self
                .closed
                .range(..=(rule, at))
                .next_back()
                .is_some_and(|(&(key, _), &end)| key == rule && at <= end)
    }

    fn publish(&mut self, mut episodes: Vec<Episode>) -> Vec<Alarm> {
        episodes.sort_by_key(|run| (run.start, run.rule));
        let mut changes = Vec::new();
        for run in episodes {
            let rule = run.rule;
            let aid = if let Some(aid) = run.published {
                if self
                    .open
                    .get(&rule)
                    .is_none_or(|(_, alarm)| alarm.aid != aid)
                {
                    continue;
                }
                aid
            } else {
                // Incomplete backlog evidence awaits a clear or a live witness.
                if !run.live && run.end.is_none() {
                    continue;
                }
                self.last_aid += 1;
                self.last_aid
            };
            // A live hold can confirm a still-open low. If the clear
            // was already in the past when we discovered that low,
            // both messages belong to history.
            let history = !run.live
                || (run.published.is_none() && run.end.is_some_and(|end| Some(end) <= self.newest));
            let mark = |at: Point, transition, evidence: &Evidence| Alarm {
                boot: at.boot,
                aid,
                rule,
                at_ms: at.at_ms,
                history,
                quality: evidence.quality,
                transition,
                value: evidence.value.clone(),
            };
            let trail = self.rules.entry(rule).or_default();
            if let Some(start) = trail.get_mut(&run.start)
                && start.published.is_none()
            {
                let alarm = mark(run.start, Transition::Active, start);
                start.published = Some(aid);
                if run.end.is_none() {
                    self.open.insert(rule, (run.start, alarm.clone()));
                }
                changes.push((run.start, alarm));
            }
            if let Some(end) = run.end
                && let Some(clear) = trail.get(&end)
            {
                self.closed.insert((rule, run.start), end);
                if !history {
                    self.open.remove(&rule);
                }
                changes.push((end, mark(end, Transition::Cleared, clear)));
            }
        }
        changes.sort_by_key(|(at, alarm)| (*at, alarm.rule));
        changes.into_iter().map(|(_, alarm)| alarm).collect()
    }
}

struct Episode {
    start: Point,
    rule: Rule,
    end: Option<Point>,
    live: bool,
    last: Point,
    published: Option<u32>,
}

impl Episode {
    fn new(start: Point, rule: Rule) -> Self {
        Self {
            start,
            rule,
            end: None,
            live: false,
            last: start,
            published: None,
        }
    }
}

// T normally continues across boots. A gap or reset is not proof of
// continuity. Inspect retained winners, never iterate an untrusted u32 span.
fn connected(winners: &Winners, left: Point, right: Point) -> bool {
    let a = (left.boot, left.sequence);
    let b = (right.boot, right.sequence);
    let (first, last) = (a.min(b), a.max(b));
    let mut previous = first.1;
    winners
        .range((Excluded(first), Included(last)))
        .all(|(&(_, sequence), _)| {
            let adjacent = previous.checked_add(1) == Some(sequence);
            previous = sequence;
            adjacent
        })
}
