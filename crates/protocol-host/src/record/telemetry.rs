//! Catalogue-independent rc.3 telemetry. Only the agreed original slice is decoded.
use super::{CheckedPacket, PacketProposal, RecordIdentity};

mod can;
pub mod event;
mod gps;
mod io;
pub mod snapshot;
pub use can::{FrameFormat, Sample};
pub use gps::Fix;
pub use io::{Entry, Reading};

/// One original body, still available after any content error.
#[derive(Clone, Copy)]
pub struct Item<'a> {
    identity: RecordIdentity,
    body: &'a [u8],
}

impl std::fmt::Debug for Item<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Item")
            .field("identity", &self.identity)
            .field("size", &self.body.len())
            .finish()
    }
}

impl<'a> CheckedPacket<'a> {
    /// Bind host-derived spans to original bytes after complete guest agreement.
    /// Non-telemetry or any disagreement returns no items.
    #[must_use]
    pub fn telemetry(self, proposal: &PacketProposal) -> Option<Vec<Item<'a>>> {
        let items = self.persistent(proposal)?;
        (proposal.kind == 0x10).then_some(items)
    }

    /// Bind agreed EVENT or TELEMETRY spans to the original packet.
    #[must_use]
    pub fn persistent(self, proposal: &PacketProposal) -> Option<Vec<Item<'a>>> {
        let bytes = self.bytes();
        let agreed = self.agree(proposal)?;
        if !matches!(agreed.kind, 0x10 | 0x11) {
            return None;
        }
        agreed
            .items
            .into_iter()
            .map(|span| {
                let start = usize::from(span.offset);
                Some(Item {
                    identity: span.key?,
                    body: bytes.get(start..start + usize::from(span.size))?,
                })
            })
            .collect()
    }
}

/// Permanent content failures on a bounded identifiable record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordError {
    /// Invalid event value, reference or scope.
    Event,
    /// Incomplete header, bad priority or inconsistent clock.
    Header,
    /// Length, multiplicity, placement or count mismatch.
    Elements,
    /// Unsupported mandatory tag.
    Critical(u8),
    /// Malformed CAN group or frame.
    Can,
    /// Offset overflow or missing zero offset.
    Time,
    /// Malformed I/O entries.
    Io,
    /// Invalid GPS fix.
    Gps,
    /// Inconsistent acquisition reference.
    Reference,
}

/// Clock domain of the original observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Clock {
    /// Milliseconds within the original boot.
    Uptime,
    /// GNSS Unix milliseconds.
    Gnss,
    /// NTP Unix milliseconds.
    Ntp,
}

/// Source evidence scoped to one original record.
#[derive(Debug)]
pub struct Evidence<'a> {
    /// Original bytes and identity.
    pub item: Item<'a>,
    /// Normal, high or urgent.
    pub priority: u8,
    /// Capture clock, independent of receipt time.
    pub clock: Clock,
    /// Oldest sample or observation time.
    pub base_ms: u64,
    /// Seconds since synchronization, if known.
    pub age_s: Option<u32>,
    /// Samples in original wire order across both groups.
    pub samples: Vec<Sample<'a>>,
    /// Independent position observation.
    pub gps: Option<Fix>,
    /// Original I/O order.
    pub io: Vec<Entry<'a>>,
    /// Uninterpreted extension values in wire order.
    pub optional: Vec<(u8, &'a [u8])>,
}

impl<'a> Item<'a> {
    /// Original immutable body, excluding the packet's length prefix.
    #[must_use]
    pub const fn body(&self) -> &'a [u8] {
        self.body
    }

    /// Identity checked by packet preflight.
    #[must_use]
    pub const fn identity(&self) -> RecordIdentity {
        self.identity
    }

    fn header(self, expected: u8) -> Result<(Cursor<'a>, Header), RecordError> {
        use RecordError::Header as Invalid;
        let mut input = Cursor(self.body);
        let [queue, priority, source, count] = input.array().ok_or(Invalid)?;
        if queue != expected || priority > 2 || count == 0 {
            return Err(Invalid);
        }
        input.take(8).ok_or(Invalid)?;
        let base_ms = u64::from_be_bytes(input.array().ok_or(Invalid)?);
        let age = u32::from_be_bytes(input.array().ok_or(Invalid)?);
        let clock = match source {
            0 if age == u32::MAX => Clock::Uptime,
            1 => Clock::Gnss,
            2 => Clock::Ntp,
            _ => return Err(Invalid),
        };
        Ok((
            input,
            Header {
                priority,
                count,
                clock,
                base_ms,
                age,
            },
        ))
    }

    /// Validate one new record after exact-copy arbitration.
    ///
    /// # Errors
    /// Returns a permanent record error without releasing partial observations.
    pub fn decode(self) -> Result<Evidence<'a>, RecordError> {
        use RecordError::Elements;
        let (
            mut input,
            Header {
                priority,
                count,
                clock,
                base_ms,
                age,
            },
        ) = self.header(1)?;
        let mut record = Evidence {
            item: self,
            priority,
            clock,
            base_ms,
            age_s: (age != u32::MAX).then_some(age),
            samples: Vec::new(),
            gps: None,
            io: Vec::new(),
            optional: Vec::new(),
        };
        let mut reference = None;
        for _ in 0..count {
            let [tag] = input.array().ok_or(Elements)?;
            let value = input.value().ok_or(Elements)?;
            match tag {
                1 if record.gps.is_none() => {
                    record.gps = Some(gps::fix(value).ok_or(RecordError::Gps)?);
                }
                2 if record.io.is_empty() => record.io = io::entries(value)?,
                0x81 if reference.is_none() => reference = Some(value),
                0x80 | 0x83..=0x85 | 0x87..=0xff => record.optional.push((tag, value)),
                3 => can::group(&mut record, value)?,
                5..=127 => return Err(RecordError::Critical(tag)),
                _ => return Err(Elements),
            }
        }
        if !input.0.is_empty()
            || (record.samples.is_empty() && record.gps.is_none() && record.io.is_empty())
        {
            return Err(Elements);
        }
        if let Some(value) = reference {
            can::associate(&mut record.samples, value)?;
        }
        if !record.samples.is_empty() && !record.samples.iter().any(|sample| sample.offset_ms == 0)
        {
            return Err(RecordError::Time);
        }
        Ok(record)
    }
}

struct Header {
    priority: u8,
    count: u8,
    clock: Clock,
    base_ms: u64,
    age: u32,
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (data, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(data)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn value(&mut self) -> Option<&'a [u8]> {
        let len = u16::from_be_bytes(self.array()?);
        self.take(usize::from(len)).filter(|v| !v.is_empty())
    }
}

#[cfg(test)]
mod tests;
