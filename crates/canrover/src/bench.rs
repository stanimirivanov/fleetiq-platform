//! Engineering-only raw CAN handoff. No synthetic catalogue readings or production grants.
use crate::{
    AlarmSnapshot, BootEvidence, BootProfile, BootRecord, EventContent, Origin, Rejection,
    Snapshot,
    battery::{self, Frame},
    cbor::{Map, bounded_array},
};

/// A structurally checked sample with the exact source bytes, in original wire order.
pub struct Sample {
    /// Validated device source slot.
    pub slot: &'static str,
    /// Bus 0 is locomotive slot a1. Bus 1 is battery slot a2.
    pub bus: u32,
    /// Standard CAN identifier.
    pub id: u32,
    /// Sample time relative to the batch base.
    pub offset_ms: u32,
    /// Original count since the previous sample.
    pub count: u16,
    /// Complete frame, including both trailing bytes of battery 0x3AA.
    pub data: Vec<u8>,
}

/// A validated snapshot or queued item. The caller separately checks transport and custody.
pub enum Publication<'a> {
    /// Retained configuration or status.
    State(Snapshot, Option<AlarmSnapshot<'a>>),
    /// Accepted form or verified quarantine-only content.
    Queued(Record<'a>),
}

/// A single candidate, scoped to this bench only.
pub struct Record<'a> {
    original: BootRecord<'a>,
    frames: Vec<Sample>,
}

macro_rules! redacted {
    ($($kind:ty),+) => {$(
        impl std::fmt::Debug for $kind {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_struct(stringify!($kind)).finish_non_exhaustive()
            }
        }
    )+};
}
redacted!(Publication<'_>, Record<'_>, Sample);

impl Record<'_> {
    /// Original identity and complete stable comparison bytes.
    pub fn original(&self) -> &BootRecord<'_> {
        &self.original
    }

    /// Verified raw frames. Application records and stored recovery have none.
    pub fn frames(&self) -> &[Sample] {
        &self.frames
    }

    /// Stored recovery cannot be accepted as ordinary data.
    pub fn quarantine_only(&self) -> bool {
        self.original.content() == EventContent::Stored
    }

    /// Encode the original outcome only after committing the winner or its matching repeat.
    pub fn winner_receipt(&self) -> Vec<u8> {
        if self.quarantine_only() {
            self.original.quarantined_receipt()
        } else {
            self.original.bench_receipt()
        }
    }
}

impl BootProfile<'_> {
    /// Validate the two-source engineering profile without conferring live authority.
    /// # Errors
    /// Unsupported or damaged records cannot release device storage.
    pub fn bench_publication<'a>(
        &'a self,
        topic: &str,
        bytes: &'a [u8],
    ) -> Result<Publication<'a>, Rejection> {
        if topic.ends_with("/status") || topic.ends_with("/meta") {
            let (state, alarms) = self
                .snapshot_with_alarms(topic, bytes)
                .map_err(|_| Rejection::Mismatch)?;
            if let Snapshot::Metadata { lists, .. } = &state {
                let map = Map::parse(bytes).ok_or(Rejection::Format)?;
                let valid = metadata(&map, lists, self.max_payload);
                valid.ok_or(Rejection::Mismatch)?;
            }
            return Ok(Publication::State(state, alarms));
        }
        let BootEvidence::Identified(original) = self.normaliser_evidence(topic, bytes)? else {
            return Err(Rejection::Format);
        };
        let frames = match original.content() {
            EventContent::Other => {
                samples(original.stable().as_bytes()).ok_or(Rejection::Mismatch)?
            }
            EventContent::Boot
            | EventContent::Application
            | EventContent::DeviceAlarm
            | EventContent::Stored => Vec::new(),
            _ => return Err(Rejection::Mismatch),
        };
        Ok(Publication::Queued(Record { original, frames }))
    }
}

struct Source {
    slot: &'static str,
    kind: &'static str,
    list: &'static str,
    crc: u32,
}

// Indexed by CAN bus for both metadata and telemetry validation.
const SOURCES: [Source; 2] = [
    Source {
        slot: "a1",
        kind: "locomotive",
        list: "es3000-loco",
        crc: 0x8b96_bd0c,
    },
    Source {
        slot: "a2",
        kind: "battery",
        list: "enersys-battery",
        crc: 0xdea2_a3f8,
    },
];

fn metadata(map: &Map<'_>, lists: &[crate::IdList], max: usize) -> Option<()> {
    let limits = Map::parse(map.get("lim")?)?;
    if usize::try_from(limits.number("maxp")?).ok()? != max || lists.len() != SOURCES.len() {
        return None;
    }
    for (item, list) in bounded_array(map.get("src")?, SOURCES.len())?
        .iter()
        .zip(lists)
    {
        let source = SOURCES.get(usize::try_from(list.bus?).ok()?)?;
        if list.slot != source.slot
            || Map::parse(item)?.text("kind")? != source.kind
            || list.name()? != source.list
            || list.version()? != 1
            || list.origin() != Origin::Changed
            || list.crc != source.crc
        {
            return None;
        }
    }
    Some(())
}

fn samples(bytes: &[u8]) -> Option<Vec<Sample>> {
    let map = Map::parse(bytes)?;
    battery::validate(&map)?;
    let mut samples = Vec::new();
    let mut buses = [false; SOURCES.len()];
    for item in bounded_array(map.get("p")?, SOURCES.len())? {
        let part = Map::parse(item)?;
        let bus = part.number("bus")?;
        let index = usize::try_from(bus).ok()?;
        let source = SOURCES.get(index)?;
        if part.text("src")? != source.slot
            || ["cat", "i", "r", "qx", "s"]
                .iter()
                .any(|k| part.get(k).is_some())
        {
            return None;
        }
        let seen = buses.get_mut(index)?;
        let frames = bounded_array(part.get("f")?, 256)?;
        if *seen || frames.is_empty() {
            return None;
        }
        *seen = true;
        for raw in frames {
            let frame = Frame::parse(raw, map.unsigned("t0"))?;
            // These are the observed standard identifiers and lengths only.
            let size = match (bus, frame.id) {
                (0, 0x1a7..=0x1a9 | 0x226 | 0x26e | 0x2a7..=0x2a9 | 0x36e | 0x46e)
                | (1, 0x1aa | 0x2aa) => 8,
                (1, 0x3aa) => 7,
                (1, 0x72a) => 1,
                _ => return None,
            };
            if frame.data.len() != size || frame.flags.unwrap_or_default() & 3 != 0 {
                return None;
            }
            samples.push(Sample {
                slot: source.slot,
                bus,
                id: frame.id,
                offset_ms: frame.offset_ms,
                count: frame.count,
                data: frame.data.to_vec(),
            });
        }
    }
    (buses == [true, true] && samples.iter().any(|s| s.offset_ms == 0)).then_some(samples)
}
