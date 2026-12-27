//! Reconcile decisive observations in acquisition order. Delivery order
//! decides only which alarm numbers have already been assigned.
use super::{Alarm, Rule, Transition};
use crate::{BatteryEvidence, TelemetryDelivery, battery::Value};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct Point {
    at_ms: u64,
    boot: u32,
    source_ms: Option<u64>,
    sequence: u32,
    frame: usize,
}

struct Evidence {
    transition: Transition,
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
    pub(super) open: BTreeMap<Rule, Alarm>,
    last_aid: u32,
    count: usize,
}

impl Timeline {
    pub(super) fn observe(
        &mut self,
        batch: &BatteryEvidence<'_>,
        time: super::time::Time,
    ) -> Result<Vec<Alarm>, super::Error> {
        // At most two decisions per sample. The bound also keeps every
        // allocated alarm number representable, including on replay.
        if self.count + batch.samples().len() * 2 > 65_536 {
            return Err(super::Error::Capacity);
        }
        let point = |frame, offset_ms: u32| Point {
            at_ms: time.base + u64::from(offset_ms),
            source_ms: batch
                .monotonic_ms()
                .map(|m| u64::from(m) + u64::from(offset_ms)),
            boot: batch.identity().boot().get(),
            sequence: batch.identity().sequence(),
            frame,
        };
        let latest = batch
            .frames()
            .iter()
            .enumerate()
            .map(|(i, f)| point(i, f.offset_ms))
            .max();
        let mut touched = std::collections::BTreeSet::new();
        for sample in batch.samples() {
            let at = point(sample.frame, sample.offset_ms);
            let Some(value) = sample.reading.value() else {
                continue;
            };
            for &(rule, transition) in Rule::decisions(sample) {
                let older = Some(at) < self.newest;
                // A late sample inside an already visible episode cannot
                // revoke that episode or split it into two new alarms.
                if older && self.already_published(rule, at) {
                    continue;
                }
                self.rules.entry(rule).or_default().insert(
                    at,
                    Evidence {
                        transition,
                        value: value.clone(),
                        quality: time.quality,
                        live: !older && batch.delivery() != TelemetryDelivery::History,
                        published: None,
                    },
                );
                self.count += 1;
                touched.insert(rule);
            }
        }
        self.newest = self.newest.max(latest);
        let mut episodes = Vec::new();
        for rule in touched {
            let mut active = None;
            let Some(trail) = self.rules.get(&rule) else {
                continue;
            };
            for (&at, evidence) in trail {
                match evidence.transition {
                    Transition::Active => {
                        let run = active.get_or_insert(Episode::new(at, rule));
                        run.live |= evidence.live;
                        run.published = run.published.or(evidence.published);
                    }
                    Transition::Cleared => {
                        if let Some(mut run) = active.take() {
                            run.end = Some(at);
                            episodes.push(run);
                        }
                    }
                }
            }
            if let Some(run) = active {
                episodes.push(run);
            }
        }
        Ok(self.publish(episodes))
    }

    fn already_published(&self, rule: Rule, at: Point) -> bool {
        self.open
            .get(&rule)
            .is_some_and(|alarm| at.at_ms >= alarm.at_ms)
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
                if self.open.get(&rule).is_none_or(|alarm| alarm.aid != aid) {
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
            let history = !run.live;
            let mark = |at, evidence: &Evidence| Alarm {
                aid,
                rule,
                at_ms: at,
                history,
                quality: evidence.quality,
                transition: evidence.transition,
                value: evidence.value.clone(),
            };
            let trail = self.rules.entry(rule).or_default();
            if let Some(start) = trail.get_mut(&run.start)
                && start.published.is_none()
            {
                let alarm = mark(run.start.at_ms, start);
                start.published = Some(aid);
                if run.end.is_none() {
                    self.open.insert(rule, alarm.clone());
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
                changes.push((end, mark(end.at_ms, clear)));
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
    published: Option<u32>,
}

impl Episode {
    fn new(start: Point, rule: Rule) -> Self {
        Self {
            start,
            rule,
            end: None,
            live: false,
            published: None,
        }
    }
}
