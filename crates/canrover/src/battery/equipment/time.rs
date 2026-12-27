//! Apply the host's selected boot evidence to this complete first revision.
use super::Error;
use crate::{BatteryEvidence, boot::UTC, cbor::Map};

/// Timing evidence for this batch from the authorized boot-clock snapshot.
/// The host must match tenant, device, boot and original source milliseconds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Clock {
    /// Use the verified device UTC, never arrival or publication.
    Device,
    /// Use the resolved base and E witness from `canrover_batch_time`.
    Anchored {
        /// UTC base for this monotonic batch.
        t0_ms: u64,
        /// Anchor selected within the creating boot.
        anchor_sequence: u32,
    },
    /// Use only for an unanchored boot with both verified bounds.
    Estimated {
        /// Earliest permitted base.
        lo_ms: u64,
        /// Latest permitted frame.
        hi_ms: u64,
    },
}

/// Provenance of an equipment transition, including historical corrections.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimeQuality {
    /// Original GNSS clock and age in seconds.
    Gnss(u32),
    /// Original NTP clock and age in seconds.
    Ntp(u32),
    /// Converted using the creating boot's anchor.
    Anchored {
        /// Selected E sequence.
        anchor_sequence: u32,
    },
    /// Estimated UTC bounded by neighboring evidence.
    Estimated {
        /// Inclusive lower bound.
        lo_ms: u64,
        /// Inclusive upper bound.
        hi_ms: u64,
    },
}

#[derive(Clone, Copy)]
pub(super) struct Time {
    pub base: u64,
    pub quality: TimeQuality,
}

impl Clock {
    pub(super) fn resolve(self, batch: &BatteryEvidence<'_>) -> Result<Time, Error> {
        let span = batch
            .frames()
            .iter()
            .map(|f| u64::from(f.offset_ms))
            .max()
            .unwrap_or(0);
        let (base, quality) = match (self, batch.monotonic_ms()) {
            (Self::Device, None) => device_time(batch).ok_or(Error::Time)?,
            (
                Self::Anchored {
                    t0_ms,
                    anchor_sequence,
                },
                Some(_),
            ) => (t0_ms, TimeQuality::Anchored { anchor_sequence }),
            (Self::Estimated { lo_ms, hi_ms }, Some(m0))
                if UTC.contains(&lo_ms) && UTC.contains(&hi_ms) && lo_ms + span <= hi_ms =>
            {
                let base = (lo_ms + u64::from(m0)).min(hi_ms - span);
                (base, TimeQuality::Estimated { lo_ms, hi_ms })
            }
            _ => return Err(Error::Time),
        };
        if !UTC.contains(&base) || !UTC.contains(&(base + span)) {
            return Err(Error::Time);
        }
        Ok(Time { base, quality })
    }
}

fn device_time(batch: &BatteryEvidence<'_>) -> Option<(u64, TimeQuality)> {
    let map = Map::publication(batch.publication())?;
    let tq = Map::parse(map.get("tq")?)?;
    let age = tq.number("age")?;
    let quality = match tq.text("src")? {
        "gnss" => TimeQuality::Gnss(age),
        "ntp" => TimeQuality::Ntp(age),
        _ => return None,
    };
    Some((map.unsigned("t0")?, quality))
}
