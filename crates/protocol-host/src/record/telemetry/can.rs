use super::{
    Cursor, Evidence,
    RecordError::{self, Can, Time},
};

/// Actual wire format, independent of identifier width and payload length.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameFormat {
    /// Classical CAN.
    Classical,
    /// CAN FD with optional BRS and ESI status.
    Fd {
        /// Bit rate switch when known.
        brs: Option<bool>,
        /// Error state indicator when known.
        esi: Option<bool>,
    },
}

/// A sample is identified by its parent record and ordinal.
#[derive(Debug)]
pub struct Sample<'a> {
    /// Zero-based wire position across buses.
    pub ordinal: usize,
    /// Physical CAN bus.
    pub bus: u8,
    /// Capture-time source slot.
    pub slot: u8,
    /// Capture-time configuration, if supplied for this bus and slot.
    pub config_ref: Option<u32>,
    /// Numeric identifier without flag bits.
    pub id: u32,
    /// All original sample flags.
    pub flags: u8,
    /// Milliseconds after the original base.
    pub offset_ms: u32,
    /// Checked absolute time in the record clock domain.
    pub capture_ms: u64,
    /// Observations including this sample. The maximum is a lower bound.
    pub observed: u16,
    /// Exact data bytes, including zeros.
    pub payload: &'a [u8],
}

impl Sample<'_> {
    /// Gate interpretation against an already selected layout without altering evidence.
    #[must_use]
    pub fn matches_layout(&self, fd: bool, width: u8) -> bool {
        matches!(self.format(), FrameFormat::Fd { .. }) == fd
            && self.payload.len() == usize::from(width)
    }

    /// True for a 29-bit identifier, even when the value fits in eleven bits.
    #[must_use]
    pub const fn extended(&self) -> bool {
        self.flags & 1 != 0
    }

    /// True when the observation count is a lower bound.
    #[must_use]
    pub const fn saturated(&self) -> bool {
        self.observed == u16::MAX
    }

    /// Preserve the distinction between absent and known-clear status bits.
    #[must_use]
    pub fn format(&self) -> FrameFormat {
        if self.flags & 2 == 0 {
            return FrameFormat::Classical;
        }
        let known = self.flags & 0x40 != 0;
        FrameFormat::Fd {
            brs: known.then_some(self.flags & 0x10 != 0),
            esi: known.then_some(self.flags & 0x20 != 0),
        }
    }
}

pub(super) fn group<'a>(record: &mut Evidence<'a>, value: &'a [u8]) -> Result<(), RecordError> {
    let mut input = Cursor(value);
    let [bus, slot, count] = input.array().ok_or(Can)?;
    if bus > 1 || slot == 0 || count == 0 || record.samples.iter().any(|s| s.bus == bus) {
        return Err(Can);
    }
    for _ in 0..count {
        let id = u32::from_be_bytes(input.array().ok_or(Can)?);
        let offset_ms = u32::from_be_bytes(input.array().ok_or(Can)?);
        let observed = u16::from_be_bytes(input.array().ok_or(Can)?);
        let [flags, width] = input.array().ok_or(Can)?;
        let max_id = if flags & 1 == 0 { 0x7ff } else { 0x1fff_ffff };
        let fd = flags & 2 != 0;
        if id > max_id
            || observed == 0
            || flags & 0x88 != 0
            || (!fd && flags & 0x70 != 0)
            || (flags & 0x40 == 0 && flags & 0x30 != 0)
            || !(width <= 8 || fd && matches!(width, 12 | 16 | 20 | 24 | 32 | 48 | 64))
        {
            return Err(Can);
        }
        let payload = input.take(usize::from(width)).ok_or(Can)?;
        let capture_ms = record
            .base_ms
            .checked_add(u64::from(offset_ms))
            .ok_or(Time)?;
        record.samples.push(Sample {
            bus,
            slot,
            config_ref: None,
            id,
            flags,
            ordinal: record.samples.len(),
            offset_ms,
            capture_ms,
            observed,
            payload,
        });
    }
    if !input.0.is_empty() {
        return Err(Can);
    }
    Ok(())
}

pub(super) fn associate(samples: &mut [Sample<'_>], value: &[u8]) -> Result<(), RecordError> {
    use RecordError::Reference;
    if !matches!(value.len(), 6 | 12) {
        return Err(Reference);
    }
    for &[bus, slot, a, b, c, d] in value.as_chunks::<6>().0 {
        let reference = u32::from_be_bytes([a, b, c, d]);
        let mut matched = false;
        for sample in samples.iter_mut().filter(|sample| sample.bus == bus) {
            if sample.slot != slot || sample.config_ref.is_some() || reference == 0 {
                return Err(Reference);
            }
            sample.config_ref = Some(reference);
            matched = true;
        }
        if !matched {
            return Err(Reference);
        }
    }
    Ok(())
}
