//! Native normaliser decisions for the pinned battery. The caller owns tenant
//! and device assignment, durable ordering, commit and publication authority.
mod silence;
mod timeline;
pub use silence::{Cadence, Lost, Schedule, Template};
mod time;
use super::{Reading, Sample, Value};
use crate::{BatteryEvidence, BootProfile};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    num::NonZeroU32,
};
pub use time::{Clock, TimeQuality};

/// Catalogue order breaks ties between rules on the same measurement.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Rule {
    /// Index 0, percent with hysteresis.
    LowCharge,
    /// Index 4, bit zero.
    TemperatureHigh,
    /// Index 4, bit one.
    TemperatureCritical,
    /// Index 10, mode four.
    Fault,
}

impl Rule {
    /// Stable equipment key within example-battery v1.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::LowCharge => "battery.soc_low",
            Self::TemperatureHigh => "battery.temp_high",
            Self::TemperatureCritical => "battery.temp_critical",
            Self::Fault => "battery.fault",
        }
    }

    /// Pinned FMS severity.
    #[must_use]
    pub const fn severity(self) -> u8 {
        match self {
            Self::LowCharge | Self::TemperatureHigh => 2,
            Self::TemperatureCritical | Self::Fault => 3,
        }
    }

    fn index(self) -> u16 {
        match self {
            Self::LowCharge => 0,
            Self::TemperatureHigh | Self::TemperatureCritical => 4,
            Self::Fault => 10,
        }
    }

    fn decisions(sample: &Sample) -> impl Iterator<Item = (Self, Decision)> {
        use Decision::{Activate, Clear, Hold};
        [
            Self::LowCharge,
            Self::TemperatureHigh,
            Self::TemperatureCritical,
            Self::Fault,
        ]
        .into_iter()
        .filter(move |rule| {
            rule.index() == sample.signal.index && matches!(sample.reading, Reading::Good(_))
        })
        .map(move |rule| {
            // Charge counts half-percent steps. Compare exactly.
            let decision = match rule {
                Self::LowCharge if sample.raw < 40 => Activate,
                Self::LowCharge if sample.raw < 44 => Hold,
                Self::TemperatureHigh if sample.raw & 1 != 0 => Activate,
                Self::TemperatureCritical if sample.raw & 2 != 0 => Activate,
                Self::Fault if sample.raw == 4 => Activate,
                _ => Clear,
            };
            (rule, decision)
        })
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Decision {
    Activate,
    Hold,
    Clear,
}

/// State on the normaliser's equipment alarm topic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Transition {
    /// Opening or start correction.
    Active,
    /// Positive evidence that the condition ended.
    Cleared,
}

/// A normaliser alarm for the pinned slot. No device E identity or authority.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Alarm {
    /// Creating boot of the transition, even on a delayed start correction.
    pub boot: NonZeroU32,
    /// Unique per device, shared by the activation and clear.
    pub aid: u32,
    /// Catalogue alarm and severity.
    pub rule: Rule,
    /// Acquisition time in UTC milliseconds.
    pub at_ms: u64,
    /// Clock evidence of the original frame.
    pub quality: TimeQuality,
    /// Condition observed.
    pub transition: Transition,
    /// Only for a completed historical episode.
    pub history: bool,
    /// Exact scaled evidence at the transition.
    pub value: Value,
}

impl Alarm {
    /// Pinned equipment slot.
    pub const fn source(&self) -> &'static str {
        super::SLOT
    }
    /// FMS alarm authority, independent of the device alarm stream.
    pub const fn authority(&self) -> &'static str {
        "equip"
    }
}

/// CAN format participates in the identity even below 0x800.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub enum CanId {
    /// Eleven-bit identifier.
    Standard(u32),
    /// Twenty-nine-bit identifier.
    Extended(u32),
}

impl fmt::Debug for CanId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CanId(..)")
    }
}

/// One group of newly encountered identifiers in this source and catalogue.
/// Retain the namespace with the event even for equal numeric identifiers.
#[derive(Debug, Eq, PartialEq)]
pub struct UnknownIds {
    /// Between one and eight distinct identifiers in first acquisition order.
    pub ids: Vec<CanId>,
}

impl UnknownIds {
    /// Registered normaliser event key.
    pub const fn key(&self) -> &'static str {
        "data.unknown_id"
    }
    /// Registry severity.
    pub const fn severity(&self) -> u8 {
        1
    }
    /// Pinned source.
    pub const fn source(&self) -> &'static str {
        super::SLOT
    }
    /// Source bus.
    pub const fn bus(&self) -> u32 {
        super::BUS
    }
    /// Exact catalogue revision.
    pub const fn catalogue(&self) -> &'static str {
        super::HASH
    }
}

/// Proposed work to commit alongside the new state and decoded revision.
#[must_use]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// In deterministic acquisition order, with activation before clear.
    pub alarms: Vec<Alarm>,
    /// Normaliser data events, after the alarm messages.
    pub events: Vec<UnknownIds>,
    /// Append to the sparse telemetry portion before the outbox messages.
    pub lost: Vec<Lost>,
}

/// No partial work can be accepted on failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// Evidence belongs to another commissioned device or artifact.
    Scope,
    /// Another stable publication already won the original T identity.
    Conflict,
    /// UTC acquisition time is unavailable or inconsistent.
    Time,
    /// The normaliser cannot represent another effect.
    Capacity,
}

/// Visibility of an open condition. Uncertainty is never a transition.
#[derive(Debug, Eq, PartialEq)]
pub enum Current<'a> {
    /// Current source evidence is available.
    Active(&'a Alarm),
    /// Preserve the same activation through loss of contact.
    Unknown(&'a Alarm),
}

type Position = (NonZeroU32, u32);
type Winners = BTreeMap<Position, Vec<u8>>;

/// Synthetic equipment history for one tenant-owned commissioned device.
pub struct Equipment<'a> {
    pub(crate) profile: &'a BootProfile<'a>,
    winners: Winners,
    reported: BTreeSet<CanId>,
    estimates: BTreeMap<NonZeroU32, u64>,
    timeline: timeline::Timeline,
    sources: silence::Sources,
}

impl fmt::Debug for Equipment<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Equipment").finish_non_exhaustive()
    }
}

impl<'a> Equipment<'a> {
    /// Start a fresh assignment. Never reset on reconnect or reboot.
    #[must_use]
    pub fn new(profile: &'a BootProfile<'a>) -> Self {
        Self {
            profile,
            winners: BTreeMap::new(),
            reported: BTreeSet::new(),
            estimates: BTreeMap::new(),
            timeline: timeline::Timeline::default(),
            sources: silence::Sources::default(),
        }
    }

    /// Open activations in rule order, including ones whose visibility
    /// is unknown. A stale report cannot clear an activation.
    pub fn activations(&self) -> impl Iterator<Item = &Alarm> {
        self.timeline.open.values().map(|(_, alarm)| alarm)
    }

    /// Read a condition with the commissioned state reader's battery status.
    /// Pass None for stale, unconfirmed or absent status. A CAN fault affects
    /// only the reported bus. No status can create or clear equipment alarms.
    #[must_use]
    pub fn current(&self, rule: Rule, reported: Option<crate::Status>) -> Option<Current<'_>> {
        let (_, open) = self.timeline.open.get(&rule)?;
        if reported.is_some_and(|s| {
            s.mode() != crate::Mode::Offline
                && s.can_faults & (1 << super::BUS) == 0
                && self.sources.available(rule.index(), s.boot())
        }) {
            Some(Current::Active(open))
        } else {
            Some(Current::Unknown(open))
        }
    }

    fn candidate(
        &self,
        identity: crate::EventIdentity<'_>,
        stable: &[u8],
    ) -> Result<Option<Position>, Error> {
        if self.profile.org != identity.organisation()
            || self.profile.did != identity.device_id()
            || identity.queue_ring() != crate::QueueRing::Telemetry
        {
            return Err(Error::Scope);
        }
        let key = (identity.boot(), identity.sequence());
        if let Some(winner) = self.winners.get(&key) {
            return if winner == stable {
                Ok(None)
            } else {
                Err(Error::Conflict)
            };
        }
        if self.winners.len() >= 4096 {
            return Err(Error::Capacity);
        }
        Ok(Some(key))
    }

    /// Include a verified diagnostic winner sharing the T sequence.
    /// Its presence may settle a gap between measurements. Its contents
    /// and clock never supply equipment observations or CAN freshness.
    /// # Errors
    /// Rejects E events, foreign devices, conflicts and exhausted bounds.
    pub fn include_diagnostic(
        &mut self,
        diagnostic: &crate::BootEvent<'_>,
    ) -> Result<Changes, Error> {
        let stable = diagnostic.stable().as_bytes();
        let Some(key) = self.candidate(diagnostic.identity(), stable)? else {
            return Ok(Changes::default());
        };
        self.winners.insert(key, stable.to_vec());
        Ok(Changes {
            alarms: self.timeline.reconcile(&self.winners),
            ..Changes::default()
        })
    }

    /// Evaluate only complete, verified first revisions.
    /// # Errors
    /// Rejects inconsistent assignment, missing time or exhausted bounds.
    pub fn apply(
        &mut self,
        batch: &BatteryEvidence<'_>,
        clock: Clock,
        schedule: Option<&Schedule>,
    ) -> Result<Changes, Error> {
        if self.profile.artifact_sha256 != batch.artifact_sha256() {
            return Err(Error::Scope);
        }
        let stable = batch.stable().as_bytes();
        let Some(key) = self.candidate(batch.identity(), stable)? else {
            return Ok(Changes::default());
        };
        let mut unknown: Vec<_> = batch
            .frames()
            .iter()
            .filter(|frame| !frame.known())
            .collect();
        unknown.sort_by_key(|frame| frame.offset_ms);
        let mut fresh = BTreeSet::new();
        let ids: Vec<_> = unknown
            .into_iter()
            .map(|frame| {
                if frame.extended() {
                    CanId::Extended(frame.id)
                } else {
                    CanId::Standard(frame.id)
                }
            })
            .filter(|id| !self.reported.contains(id) && fresh.insert(*id))
            .collect();
        if self.reported.len() + fresh.len() > 65_536 {
            return Err(Error::Capacity);
        }
        let time = clock.resolve(batch, self.estimates.get(&key.0).copied())?;
        let mut sources = self.sources.clone();
        let lost = sources.observe(batch, time, schedule)?;
        self.timeline.check_capacity(batch)?;
        self.winners.insert(key, stable.to_vec());
        let changes = Changes {
            lost,
            events: ids
                .chunks(8)
                .map(|ids| UnknownIds { ids: ids.to_vec() })
                .collect(),
            alarms: self.timeline.observe(batch, time, &self.winners),
        };
        if let Some(origin) = time.estimate_origin {
            self.estimates.insert(key.0, origin);
        }
        self.sources = sources;
        self.reported.extend(fresh);
        Ok(changes)
    }
}
