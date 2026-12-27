//! Read only the original, already admitted handoff. No transport authority.
use super::{Map, QueueRing, Rejection, Rejection::Format};

/// Projection of one stable event, device alarm or diagnostic. Original details and all
/// compatible minor extensions remain attached to its immutable message.
pub struct ApplicationRecord<'a> {
    /// Acquisition time in milliseconds since boot or UTC Unix epoch.
    pub source_ms: i64,
    /// Device clock at acquisition. `none` denotes boot-relative time.
    pub clock: &'a str,
    /// Age of the last synchronization in seconds when UTC was available.
    pub age: Option<u32>,
    /// Device clock correspondence (milliseconds since this boot, Unix
    /// milliseconds). The event timestamp itself is independent of this pair.
    pub anchor: Option<(u32, i64)>,
    /// Generic event, device alarm or diagnostic evidence.
    pub kind: ApplicationKind<'a>,
}

/// Application-visible fields. A missing diagnostic count is distinct from zero.
pub enum ApplicationKind<'a> {
    /// Every event retains its original key, including unknown minor additions.
    Event {
        /// Registered or future device event key.
        key: &'a str,
        /// Reporting device or equipment slot.
        slot: &'a str,
        /// Device severity code.
        severity: u8,
    },
    /// Device alarm transition on E. The creating boot and device scope
    /// the activation sequence. A later sequence for that ID is a clear.
    DeviceAlarm {
        /// Original device alarm key, including minor additions.
        key: &'a str,
        /// Activation sequence in the original boot.
        id: u32,
        /// CAN bus number when applicable.
        bus: Option<u8>,
        /// Registry severity.
        severity: u8,
    },
    /// Cumulative counters since the creating boot.
    Diagnostic {
        /// Device uptime in seconds.
        uptime: u32,
        /// Records actually dropped.
        dropped: Option<u64>,
        /// Records released after quarantine.
        quarantined: Option<u64>,
    },
}

impl<'a> ApplicationRecord<'a> {
    /// Check a durable application input against its original identity.
    /// No new acceptance, protocol execution or time resolution occurs.
    /// # Errors
    /// Denies inconsistent, malformed or unsupported evidence.
    pub fn read(
        stable: &'a [u8],
        org: &str,
        did: &str,
        ring: QueueRing,
        boot: u32,
        sequence: u32,
    ) -> Result<Self, Rejection> {
        let map = Map::parse(stable).ok_or(Format)?;
        crate::application::validate(&map).ok_or(Format)?;
        if map.get("h").is_some()
            || map.get("tp").is_some()
            || map.number("b") != Some(boot)
            || map.number("sq") != Some(sequence)
            || map.text("org").is_some_and(|value| value != org)
            || map.text("did").is_some_and(|value| value != did)
        {
            return Err(Rejection::Mismatch);
        }
        let quality = Map::parse(map.get("tq").ok_or(Format)?).ok_or(Format)?;
        let kind = match (ring, map.text("mt")) {
            (QueueRing::Event, Some("evt")) => ApplicationKind::Event {
                key: map.text("k").ok_or(Format)?,
                slot: map.text("src").ok_or(Format)?,
                severity: u8::try_from(map.number("sev").ok_or(Format)?).map_err(|_| Format)?,
            },
            (QueueRing::Event, Some("alm")) => ApplicationKind::DeviceAlarm {
                key: map.text("k").ok_or(Format)?,
                id: map.number("aid").ok_or(Format)?,
                bus: map
                    .number("bus")
                    .map(u8::try_from)
                    .transpose()
                    .map_err(|_| Format)?,
                severity: u8::try_from(map.number("sev").ok_or(Format)?).map_err(|_| Format)?,
            },
            (QueueRing::Telemetry, Some("diag")) => {
                let queue = map.get("q").and_then(Map::parse);
                ApplicationKind::Diagnostic {
                    uptime: map.number("up").ok_or(Format)?,
                    dropped: queue.as_ref().and_then(|q| q.unsigned("drop")),
                    quarantined: queue.as_ref().and_then(|q| q.unsigned("quar")),
                }
            }
            _ => return Err(Rejection::Mismatch),
        };
        // Details are optional on the event envelope. Only a complete
        // device pair validated against this boot can locate other records.
        let anchor = match kind {
            ApplicationKind::Event {
                key: "clock.anchor",
                slot: "dev",
                ..
            } if map.get("d").is_some() => {
                let d = map.get("d").and_then(Map::parse).ok_or(Format)?;
                Some((
                    d.number("m").ok_or(Format)?,
                    i64::try_from(d.unsigned("t").ok_or(Format)?).map_err(|_| Format)?,
                ))
            }
            _ => None,
        };
        Ok(Self {
            anchor,
            source_ms: i64::try_from(
                map.unsigned("m")
                    .or_else(|| map.unsigned("t"))
                    .ok_or(Format)?,
            )
            .map_err(|_| Format)?,
            clock: quality.text("src").ok_or(Format)?,
            age: quality.number("age"),
            kind,
        })
    }
}
