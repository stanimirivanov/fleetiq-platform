//! An ID list describes CAN traffic. Catalogue periods and batch spacing
//! are not evidence of the effective filter or its keep-alive.
use super::{
    Error, TimeQuality,
    time::{Point, Time},
};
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
        Self::restore(boot, template)
    }

    pub(crate) fn restore(boot: NonZeroU32, template: Template<'_>) -> Option<Self> {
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
struct Identifier {
    at: Point,
    timing: Option<(u32, Cadence)>,
    lost: Option<Point>,
}

#[derive(Clone)]
struct Measurement {
    at: Point,
    valid: bool,
}

/// Track the latest device batch, each identifier and each measurement
/// independently. None of these clocks can stand in for the other two.
#[derive(Clone, Default)]
pub(super) struct Sources {
    latest: Option<Point>,
    measurements: BTreeMap<u16, Measurement>,
    identifiers: BTreeMap<u32, Identifier>,
}

impl Sources {
    pub(super) fn available(&self, index: u16, boot: NonZeroU32) -> bool {
        self.measurements
            .get(&index)
            .is_some_and(|m| m.valid && m.at.boot == boot)
    }

    fn observe_measurements(&mut self, batch: &BatteryEvidence<'_>, time: Time, latest: Point) {
        for sample in batch.samples() {
            let at = time.point(sample.frame, sample.offset_ms);
            let index = sample.signal.index;
            if self.measurements.get(&index).is_none_or(|m| m.at < at) {
                self.measurements.insert(
                    index,
                    Measurement {
                        at,
                        valid: matches!(sample.reading, Reading::Good(_)),
                    },
                );
            }
        }
        // A short frame proves CAN activity but cannot refresh absent values.
        // Even a position-only batch advances the measurement age reference.
        for (&id, last) in &self.identifiers {
            for index in indexes(id, false) {
                if let Some(m) = self.measurements.get_mut(index) {
                    if let Some(loss) = last.lost {
                        m.valid = false;
                        m.at = m.at.max(loss);
                    } else if let Some((_, cadence)) = last.timing
                        && latest.at_ms > m.at.at_ms + cadence.max_age()
                    {
                        m.valid = false;
                    }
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
        let base = time.point(0, 0);
        let latest = self.latest.map_or(base, |prior| prior.max(base));
        if latest.boot != base.boot {
            return Ok(Vec::new());
        }
        if self.latest.is_some_and(|old| old.boot != base.boot) {
            self.identifiers.clear();
            self.measurements.clear();
        }
        self.latest = Some(latest);
        let schedule = schedule.filter(|s| {
            s.boot == base.boot && !matches!(time.quality, TimeQuality::Estimated { .. })
        });
        let timing = |id| {
            let s = schedule?;
            Some((s.crc, *s.entries.get(&id)?))
        };
        let mut present = BTreeMap::new();
        for (frame_index, frame) in batch.frames().iter().enumerate() {
            if frame.known() {
                let point = time.point(frame_index, frame.offset_ms);
                let (at, changed) = present.entry(frame.id).or_insert((point, false));
                *at = (*at).max(point);
                *changed |= frame.on_change();
            }
        }
        let mut lost = Vec::new();
        if base == latest {
            for (&id, last) in &mut self.identifiers {
                if last.timing != timing(id) {
                    last.timing = None;
                }
                if !batch.frames().is_empty()
                    && last.lost.is_none()
                    && !present.contains_key(&id)
                    && let Some((_, cadence)) = last.timing
                    && base.at_ms > last.at.at_ms + cadence.max_age()
                {
                    last.lost = Some(base);
                    lost.extend(indexes(id, false).iter().map(|&index| Lost { index }));
                }
            }
        }
        if batch.samples().len() + lost.len() > LIMIT {
            return Err(Error::Capacity);
        }
        for (id, (at, changed)) in present {
            let timing =
                timing(id).filter(|(_, c)| !changed || matches!(c, Cadence::OnChange { .. }));
            // Delayed sparse samples still advance their own identifier,
            // but cannot undo a more recent loss report or return.
            if self
                .identifiers
                .get(&id)
                .is_some_and(|last| last.at.max(last.lost.unwrap_or(last.at)) >= at)
            {
                continue;
            }
            self.identifiers.insert(
                id,
                Identifier {
                    at,
                    timing,
                    lost: None,
                },
            );
        }
        self.observe_measurements(batch, time, latest);
        Ok(lost)
    }
}
