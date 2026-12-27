//! FMS v1 synthetic battery profile. Only the isolated guest and the
//! independent native proposal check can invoke the bounded decoder.
mod catalogue;
#[cfg(not(target_arch = "wasm32"))]
pub mod equipment;
#[cfg(not(target_arch = "wasm32"))]
mod layout;
use crate::{
    boot,
    cbor::{Map, binary, bounded_array, coordinate, number},
};
pub use catalogue::{Reading, Signal, Value};
#[cfg(not(target_arch = "wasm32"))]
pub use layout::{DenseRow, Layout};
use std::{collections::BTreeSet, fmt, num::NonZeroU32};

/// Pinned synthetic source slot on bus zero.
pub const SLOT: &str = "a1";
/// Only this bus is commissioned for the synthetic slot.
pub const BUS: u32 = 0;
/// Reviewed catalogue name.
pub const NAME: &str = "example-battery";
/// Catalogue version, independent of the protocol and decoded revision.
pub const VERSION: u32 = 1;
/// Canonical CBOR hash16 for example-battery v1.
pub const HASH: &str = "778f39368af46d84";

// Bound work even for unknown frames and explicit nulls that emit nothing.
const LIMIT: usize = 1_200;
const EXTENDED: u8 = 1;
const CAN_FD: u8 = 2;
const ON_CHANGE: u8 = 4;

/// Original frame in wire order, including identifiers outside the catalogue.
pub struct Frame<'a> {
    /// Identifier. The extended flag is part of the lookup key.
    pub id: u32,
    /// Milliseconds after the batch base.
    pub offset_ms: u32,
    /// UTC from the device only. A boot-relative sample has no timestamp here.
    pub recorded_at_ms: Option<i64>,
    /// Exact bytes, including any bytes beyond the known fields.
    pub data: &'a [u8],
    /// Number of frames since the previous sample of this identifier.
    pub count: u16,
    /// Original flags, preserving omission separately from explicit zero.
    pub flags: Option<u8>,
}

impl<'a> Frame<'a> {
    fn parse(bytes: &'a [u8], utc: Option<u64>) -> Option<Self> {
        let fields = bounded_array(bytes, 5)?;
        let [id, dt, data, count, tail @ ..] = fields.as_slice() else {
            return None;
        };
        let flags = match tail {
            [] => None,
            [value] => Some(u8::try_from(number(value)?).ok()?),
            _ => return None,
        };
        let bits = flags.unwrap_or_default();
        let data = binary(data)?;
        let id = number(id)?;
        let max_id = if bits & EXTENDED == 0 {
            0x7ff
        } else {
            0x1fff_ffff
        };
        let max_data = if bits & CAN_FD == 0 { 8 } else { 64 };
        if bits & !(EXTENDED | CAN_FD | ON_CHANGE) != 0 || id > max_id || data.len() > max_data {
            return None;
        }
        let offset_ms = number(dt)?;
        let recorded_at_ms = if let Some(base) = utc {
            let time = base.checked_add(u64::from(offset_ms))?;
            boot::UTC.contains(&time).then_some(())?;
            Some(i64::try_from(time).ok()?)
        } else {
            None
        };
        Some(Self {
            id,
            offset_ms,
            recorded_at_ms,
            data,
            count: u16::try_from(number(count)?).ok()?,
            flags,
        })
    }

    fn extended(&self) -> bool {
        self.flags.unwrap_or_default() & EXTENDED != 0
    }

    /// Whether the device reported sending this frame because its data changed.
    pub fn on_change(&self) -> bool {
        self.flags.unwrap_or_default() & ON_CHANGE != 0
    }

    /// Whether this identifier has a definition, even for a short frame.
    pub fn known(&self) -> bool {
        !catalogue::indexes(self.id, self.extended()).is_empty()
    }
}

impl fmt::Debug for Frame<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Frame").finish_non_exhaustive()
    }
}

/// A present value or explicit source null. Samples are ordered by frame
/// time, original frame position and stable catalogue index.
pub struct Sample {
    /// Zero-based position in the original frame list.
    pub frame: usize,
    /// Milliseconds after the batch base, also used in sparse samples.
    pub offset_ms: u32,
    /// Zero-based row under the FMS repeat-identifier rule.
    pub row: usize,
    /// First offset in that row. Never replaces the actual acquisition offset.
    pub row_offset_ms: u32,
    /// Catalogue entry.
    pub signal: Signal,
    /// Sign-extended value before sentinel comparison, scaling and offset.
    pub raw: i64,
    /// Exact value and FMS quality.
    pub reading: Reading,
}

impl fmt::Debug for Sample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sample").finish_non_exhaustive()
    }
}

pub(crate) struct Batch<'a> {
    pub(crate) frames: Vec<Frame<'a>>,
    pub(crate) samples: Vec<Sample>,
}

fn frames<'a>(map: &Map<'a>) -> Option<Vec<Frame<'a>>> {
    let Some(parts) = map.get("p") else {
        map.get("pos")?;
        return Some(Vec::new());
    };
    let parts = bounded_array(parts, 1)?;
    let [part] = parts.as_slice() else {
        return None;
    };
    let part = Map::parse(part)?;
    if part.text("src")? != SLOT
        || part.number("bus")? != BUS
        || ["cat", "i", "r", "qx", "s"]
            .iter()
            .any(|k| part.get(k).is_some())
    {
        return None;
    }
    let frames = bounded_array(part.get("f")?, LIMIT)?;
    if frames.is_empty() {
        return None;
    }
    let utc = map.unsigned("t0");
    frames
        .into_iter()
        .map(|bytes| Frame::parse(bytes, utc))
        .collect()
}

fn position(map: &Map<'_>) -> Option<()> {
    let pos = Map::parse(map.get("pos")?)?;
    let fix = pos.number("fix")?;
    match (fix, pos.get("t"), pos.get("lat"), pos.get("lon")) {
        (0, None, None, None) => {
            // Before the first fix there is no position to qualify.
            if ["alt", "spd", "cog", "sat", "hdop"]
                .iter()
                .any(|key| pos.get(key).is_some())
            {
                return None;
            }
        }
        (0 | 2 | 3, Some(_), Some(lat), Some(lon)) => {
            boot::utc(&pos, "t")?;
            if fix != 0 && map.get("p").is_none() && map.unsigned("t0")? != pos.unsigned("t")? {
                return None;
            }
            if coordinate(lat)?.abs() > 90.0 || coordinate(lon)?.abs() > 180.0 {
                return None;
            }
        }
        _ => return None,
    }
    if let Some(altitude) = pos.get("alt") {
        coordinate(altitude)?;
    }
    for key in ["spd", "hdop"] {
        if let Some(bytes) = pos.get(key) {
            (coordinate(bytes)? >= 0.0).then_some(())?;
        }
    }
    if let Some(course) = pos.get("cog") {
        (0.0..360.0).contains(&coordinate(course)?).then_some(())?;
    }
    if pos.get("sat").is_some() {
        pos.number("sat")?;
    }
    Some(())
}

fn validate(map: &Map<'_>) -> Option<()> {
    map.version()?;
    NonZeroU32::new(map.number("b")?)?;
    map.number("sq")?;
    if map.text("mt")? != "tlm"
        || map.get("rev").is_some()
        || (map.get("ring").is_some() && map.text("ring")? != "t")
    {
        return None;
    }
    for key in ["org", "did"] {
        if map.get(key).is_some() {
            map.text(key)?;
        }
    }
    if map.get("pos").is_some() {
        position(map)?;
    }
    boot::acquisition(map, "t0", "m0")
}

pub(crate) fn decode<'a>(map: &Map<'a>) -> Option<Batch<'a>> {
    validate(map)?;
    let frames = frames(map)?;
    let mut ordered: Vec<_> = frames.iter().enumerate().collect();
    ordered.sort_by_key(|(_, frame)| frame.offset_ms);
    // The base is the reception time of the oldest frame, in any wire order.
    if ordered
        .first()
        .is_some_and(|(_, frame)| frame.offset_ms != 0)
    {
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut row = 0;
    let mut row_offset_ms = 0;
    let mut samples = Vec::new();
    for (ordinal, frame) in ordered {
        let offset_ms = frame.offset_ms;
        // The pinned decode_frames groups by numeric ID. Signal lookup
        // separately distinguishes the extended identifier namespace.
        if seen.contains(&frame.id) {
            seen.clear();
            row += 1;
        }
        if seen.is_empty() {
            row_offset_ms = offset_ms;
        }
        seen.insert(frame.id);
        for &index in catalogue::indexes(frame.id, frame.extended()) {
            let Some((raw, reading)) = catalogue::extract(index, frame.data) else {
                continue;
            };
            if samples.len() == LIMIT {
                return None;
            }
            samples.push(Sample {
                frame: ordinal,
                offset_ms,
                row,
                row_offset_ms,
                signal: Signal::lookup(index)?,
                raw,
                reading,
            });
        }
    }
    Some(Batch { frames, samples })
}
