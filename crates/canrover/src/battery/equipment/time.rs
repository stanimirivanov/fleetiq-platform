//! Apply the host's selected boot evidence to this complete first revision.
use super::Error;
use crate::{BatteryEvidence, boot::UTC, cbor::Map};
use std::num::NonZeroU32;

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

// All estimated samples of a boot share one ordering origin. Their
// individually clipped UTC times are evidence, not their within-boot order.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Point {
    order_ms: u64,
    pub boot: NonZeroU32,
    source_ms: Option<u64>,
    pub sequence: u32,
    frame: usize,
    pub at_ms: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Time {
    pub estimate_origin: Option<u64>,
    boot: NonZeroU32,
    sequence: u32,
    m0: Option<u32>,
    pub base: u64,
    pub quality: TimeQuality,
}

impl Time {
    pub(super) fn point(self, frame: usize, offset_ms: u32) -> Point {
        let at_ms = self.base + u64::from(offset_ms);
        Point {
            order_ms: self.estimate_origin.unwrap_or(at_ms),
            boot: self.boot,
            source_ms: self.m0.map(|m| u64::from(m) + u64::from(offset_ms)),
            sequence: self.sequence,
            frame,
            at_ms,
        }
    }
}

impl Clock {
    pub(super) fn resolve(
        self,
        batch: &BatteryEvidence<'_>,
        prior_origin: Option<u64>,
    ) -> Result<Time, Error> {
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
        Ok(Time {
            base,
            quality,
            estimate_origin: match quality {
                TimeQuality::Estimated { lo_ms, .. } => Some(prior_origin.unwrap_or(lo_ms)),
                // An anchor can arrive between two first revisions of
                // the same boot. Preserve their shared monotonic order.
                TimeQuality::Anchored { .. } => prior_origin,
                TimeQuality::Gnss(_) | TimeQuality::Ntp(_) => None,
            },
            boot: batch.identity().boot(),
            sequence: batch.identity().sequence(),
            m0: batch.monotonic_ms(),
        })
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
