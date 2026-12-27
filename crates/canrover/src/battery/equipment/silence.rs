//! An ID list describes CAN traffic. Catalogue periods and batch spacing
//! are not evidence of the effective filter or its keep-alive.
use super::{Error, TimeQuality, time::Time};
use crate::{
    BatteryEvidence, IdList, Origin,
    battery::{BUS, LIMIT, Reading, SLOT, Value, catalogue::indexes},
};
use std::{collections::BTreeMap, fmt, num::NonZeroU32};

/// Effective per-identifier timing from the host's published template store.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cadence {
    /// Effective period including any entry override.
    Periodic {
        /// Positive period in milliseconds.
        period_ms: u32,
    },
    /// Compare-mask changes can arrive earlier.
    OnChange {
        /// Positive maximum interval in milliseconds, independent of debounce.
        keep_alive_ms: u32,
    },
}

impl Cadence {
    fn max_age(self) -> u64 {
        3 * u64::from(match self {
            Self::Periodic { period_ms } => period_ms,
            Self::OnChange { keep_alive_ms } => keep_alive_ms,
        })
    }
}

/// Trusted template lookup result, independent of metadata and catalogue.
#[derive(Clone, Copy)]
pub struct Template<'a> {
    /// Published list name.
    pub name: &'a str,
    /// Published list version.
    pub version: u32,
    /// Published CRC of the actual entries.
    pub crc: u32,
    /// Known standard battery identifiers and their effective timing only.
    pub entries: &'a [(u32, Cadence)],
}

impl fmt::Debug for Template<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Template").finish_non_exhaustive()
    }
}

/// Applicable schedule from the commissioned device metadata snapshot.
pub struct Schedule {
    boot: NonZeroU32,
    crc: u32,
    entries: BTreeMap<u32, Cadence>,
}

impl fmt::Debug for Schedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Schedule").finish_non_exhaustive()
    }
}

impl Schedule {
    /// Match the exact slot, bus and unedited list in the applicable boot.
    /// Missing, changed or unresolved entries supply no timing evidence.
    #[must_use]
    pub fn matching(boot: NonZeroU32, list: &IdList, template: Template<'_>) -> Option<Self> {
        if list.slot != SLOT
            || list.bus != Some(BUS)
            || list.origin() != Origin::Template
            || list.name() != Some(template.name)
            || list.version() != Some(template.version)
            || list.hash() != Some(template.crc)
            || list.crc != template.crc
        {
            return None;
        }
        let mut entries = BTreeMap::new();
        for &(id, cadence) in template.entries {
            if indexes(id, false).is_empty()
                || cadence.max_age() == 0
                || entries.insert(id, cadence).is_some()
            {
                return None;
            }
        }
        Some(Self {
            boot,
            crc: template.crc,
            entries,
        })
    }
}

/// Synthetic sparse `COMM_LOST` evidence added to this revision only.
#[derive(Debug, Eq, PartialEq)]
pub struct Lost {
    /// Pinned measurement index.
    pub index: u16,
}

impl Lost {
    /// Sparse FMS tuple (index, offset, explicit null, quality).
    #[must_use]
    pub const fn sparse(&self) -> (u16, u32, Option<Value>, u8) {
        (self.index, 0, None, 5)
    }
}

#[derive(Clone)]
struct Last {
    at: u64,
    boot: NonZeroU32,
    timing: Option<(u32, Cadence)>,
    lost: bool,
}

/// Only the four catalogue identifiers can enter the map.
#[derive(Clone, Default)]
pub(super) struct Sources {
    latest: Option<(u64, NonZeroU32, u32)>,
    good: BTreeMap<u16, u64>,
    last: BTreeMap<u32, Last>,
}

impl Sources {
    pub(super) fn available(&self, index: u16, boot: NonZeroU32) -> bool {
        self.latest.is_some_and(|(_, source, _)| source == boot) && self.good.contains_key(&index)
    }

    fn measurements(&mut self, batch: &BatteryEvidence<'_>, base: u64) {
        // A short frame still proves CAN activity but cannot refresh an
        // absent measurement. A null or invalid value cannot confirm it.
        for sample in batch.samples() {
            let at = base + u64::from(sample.offset_ms);
            let index = sample.signal.index;
            if self.good.get(&index).is_some_and(|&last| last > at) {
                continue;
            }
            if matches!(sample.reading, Reading::Good(_)) {
                self.good.insert(index, at);
            } else {
                self.good.remove(&index);
            }
        }
        for (&id, last) in &self.last {
            for index in indexes(id, false) {
                if last.lost
                    || self.good.get(index).is_some_and(|at| {
                        last.timing
                            .is_some_and(|(_, cadence)| base > at + cadence.max_age())
                    })
                {
                    self.good.remove(index);
                }
            }
        }
    }

    pub(super) fn observe(
        &mut self,
        batch: &BatteryEvidence<'_>,
        time: Time,
        schedule: Option<&Schedule>,
    ) -> Result<Vec<Lost>, Error> {
        let mut lost = Vec::new();
        let boot = batch.identity().boot();
        let latest = (time.base, boot, batch.identity().sequence());
        if batch.frames().is_empty() || Some(latest) < self.latest {
            return Ok(lost);
        }
        if self.latest.is_some_and(|(_, old, _)| old != boot) {
            self.last.clear();
            self.good.clear();
        }
        let schedule = schedule
            .filter(|s| s.boot == boot && !matches!(time.quality, TimeQuality::Estimated { .. }));
        let timing = |id| {
            let s = schedule?;
            Some((s.crc, *s.entries.get(&id)?))
        };
        let mut present = BTreeMap::new();
        for frame in batch.frames() {
            if frame.known() {
                let (offset, changed) = present.entry(frame.id).or_insert((0, false));
                *offset = (*offset).max(frame.offset_ms);
                *changed |= frame.on_change();
            }
        }
        for (&id, last) in &mut self.last {
            if last.boot != boot || last.timing != timing(id) {
                last.timing = None;
            }
            if !last.lost
                && !present.contains_key(&id)
                && let Some((_, cadence)) = last.timing
                && time.base > last.at + cadence.max_age()
            {
                last.lost = true;
                lost.extend(indexes(id, false).iter().map(|&index| Lost { index }));
            }
        }
        if batch.samples().len() + lost.len() > LIMIT {
            return Err(Error::Capacity);
        }
        for (id, (offset, changed)) in present {
            let timing =
                timing(id).filter(|(_, c)| !changed || matches!(c, Cadence::OnChange { .. }));
            let at = time.base + u64::from(offset);
            if self.last.get(&id).is_some_and(|last| last.at > at) {
                continue;
            }
            self.last.insert(
                id,
                Last {
                    boot,
                    at,
                    timing,
                    lost: false,
                },
            );
        }
        self.measurements(batch, time.base);
        self.latest = Some(latest);
        Ok(lost)
    }
}
