//! Reconcile decisive observations in acquisition order. Delivery order
//! decides only which alarm numbers have already been assigned.
use super::{Alarm, Decision, Rule, Transition, time::Point};
use crate::{BatteryEvidence, TelemetryDelivery, battery::Value};
use std::{collections::BTreeMap, num::NonZeroU32};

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
    pub(super) fn observe(
        &mut self,
        batch: &BatteryEvidence<'_>,
        time: super::time::Time,
        received: impl Fn(NonZeroU32, u32) -> bool,
    ) -> Result<Vec<Alarm>, super::Error> {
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
        self.newest = self.newest.max(latest);
        // A position-only or unrelated batch can close a T gap.
        let mut episodes = Vec::new();
        for (&rule, trail) in &self.rules {
            let mut active: Option<Episode> = None;
            for (&at, evidence) in trail {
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
                    if evidence.live {
                        run.witness.get_or_insert(at);
                    }
                    run.published = run.published.or(evidence.published);
                }
            }
            if let Some(run) = active {
                episodes.push(run);
            }
        }
        Ok(self.publish(episodes, &received))
    }

    fn already_published(&self, rule: Rule, at: Point) -> bool {
        self.open.get(&rule).is_some_and(|(start, _)| at >= *start)
            || self
                .closed
                .range(..=(rule, at))
                .next_back()
                .is_some_and(|(&(key, _), &end)| key == rule && at <= end)
    }

    fn publish(
        &mut self,
        mut episodes: Vec<Episode>,
        received: &impl Fn(NonZeroU32, u32) -> bool,
    ) -> Vec<Alarm> {
        episodes.retain_mut(|run| {
            let Some(witness) = run.witness else {
                return true;
            };
            let Some(trail) = self.rules.get(&run.rule) else {
                return false;
            };
            // A missing intervening batch may contain a clear. Only join
            // the contiguous suffix to the live witness until it arrives.
            let mut start = None;
            let mut next = witness;
            for (&point, evidence) in trail.range(run.start..=witness).rev() {
                if point.boot == next.boot
                    && (point.sequence.min(next.sequence)..point.sequence.max(next.sequence))
                        .any(|sq| !received(point.boot, sq))
                {
                    break;
                }
                if evidence.decision == Decision::Activate {
                    start = Some(point);
                }
                next = point;
            }
            if let Some(at) = start {
                run.start = at;
                true
            } else {
                false
            }
        });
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
                if run.witness.is_none() && run.end.is_none() {
                    continue;
                }
                self.last_aid += 1;
                self.last_aid
            };
            let history = run.witness.is_none();
            let mark = |at, transition, evidence: &Evidence| Alarm {
                aid,
                rule,
                at_ms: at,
                history,
                quality: evidence.quality,
                transition,
                value: evidence.value.clone(),
            };
            let trail = self.rules.entry(rule).or_default();
            if let Some(start) = trail.get_mut(&run.start)
                && start.published.is_none()
            {
                let alarm = mark(run.start.at_ms, Transition::Active, start);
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
                changes.push((end, mark(end.at_ms, Transition::Cleared, clear)));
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
    witness: Option<Point>,
    published: Option<u32>,
}

impl Episode {
    fn new(start: Point, rule: Rule) -> Self {
        Self {
            start,
            rule,
            end: None,
            witness: None,
            published: None,
        }
    }
}
