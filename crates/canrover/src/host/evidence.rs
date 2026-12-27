//! Distinguish a bad stable record from damage to this publication alone.
mod recovery;
use super::{
    BootProfile, EventIdentity, Format, MAX_BYTES, Map, Mismatch, QueueRing, Rejection,
    StableBytes, boot,
};
use std::num::NonZeroU32;

/// Reason why a damaged arrival cannot settle an original record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Damage {
    /// No complete canonical map.
    Malformed,
    /// Absent or incompatible protocol version.
    Version,
    /// Absent or conflicting event identity or publisher claim.
    Identity,
    /// Damaged publication fields that a journal retry can replace.
    Publication,
}

/// Bounded host evidence. Neither branch authorizes acceptance or a live effect.
pub enum BootEvidence<'a> {
    /// Retain the publication without claiming the key.
    Damaged {
        /// Closed, non-sensitive diagnostic.
        reason: Damage,
        /// Original ring if readable, without authority.
        ring: Option<QueueRing>,
        /// Readable creating boot, without authority.
        boot: Option<NonZeroU32>,
        /// Readable sequence, without authority.
        sequence: Option<u32>,
        /// Complete stable input when unambiguous.
        stable: Option<StableBytes>,
    },
    /// A verified original key and complete comparison content.
    Identified(BootRecord<'a>),
}

/// Stable content classification within the commissioned event scope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventContent {
    /// A valid boot still requires guest success.
    Boot,
    /// Other validated event or diagnostic. Requires the extended guest.
    Application,
    /// Device alarm, including a verified original inside a recovery.
    DeviceAlarm,
    /// Permanent failure in an event, device alarm, diagnostic or telemetry envelope.
    InvalidApplication,
    /// Permanent failure independent of replaceable publication fields.
    InvalidBoot,
    /// Original queue bytes. Only quarantine is permitted.
    Stored,
    /// Unreadable stable bytes inside an independently verified envelope.
    Unreadable,
    /// Telemetry inside the commissioned synthetic battery subset.
    Battery,
    /// Compare against an existing winner only. Never reserve a key.
    Other,
}

/// Original record identity and comparison evidence, independent of guest success.
pub struct BootRecord<'a> {
    identity: EventIdentity<'a>,
    history: bool,
    stable: StableBytes,
    content: EventContent,
    published_ms: Option<i64>,
}

impl BootRecord<'_> {
    /// Original record identity within the caller's commissioned device.
    pub fn identity(&self) -> EventIdentity<'_> {
        self.identity
    }

    /// Complete comparison and receipt input.
    pub fn stable(&self) -> &StableBytes {
        &self.stable
    }

    /// Original publication flag, excluded from comparison.
    pub fn history(&self) -> bool {
        self.history
    }

    /// The host checks content independently of the worker result.
    pub fn content(&self) -> EventContent {
        self.content
    }

    /// UTC Unix milliseconds from this publication only. Recovery has no
    /// publication clock. Never use this field for acquisition or equality.
    pub fn published_ms(&self) -> Option<i64> {
        self.published_ms
    }

    /// Return a validated queue report only for a device event, including
    /// normal recovery. Never interpret stored or quarantined bytes as one.
    #[must_use]
    pub fn queue_report(&self) -> Option<crate::QueueReport> {
        if self.content != EventContent::Application {
            return None;
        }
        let map = Map::parse(self.stable.as_bytes())?;
        crate::application::queue_report(&map)
    }

    /// Encode this copy's receipt only after durable rejection or conflict.
    pub fn quarantined_receipt(&self) -> Vec<u8> {
        self.identity
            .receipt(super::ReceiptOutcome::Quarantined, &self.stable)
    }
}

impl BootProfile<'_> {
    /// Inspect original bytes independently of a child rejection. An otherwise
    /// valid record still needs a successful [live turn](Self::validate_live).
    /// # Errors
    /// Rejects uncommissioned topics and excessive input. Interpret the event
    /// kind only after establishing a complete, compatible v1 identity.
    pub fn evidence(&self, topic: &str, payload: &[u8]) -> Result<BootEvidence<'_>, Rejection> {
        if matches!(self.suffix(topic), Some("tlm/live" | "tlm/hist")) {
            return Err(Mismatch);
        }
        self.classify(topic, payload)
    }

    /// Opt in to the battery catalogue for ordinary and recovered telemetry.
    /// No classification alone grants acceptance.
    /// # Errors
    /// Denies uncommissioned topics and excessive input.
    pub fn normaliser_evidence(
        &self,
        topic: &str,
        payload: &[u8],
    ) -> Result<BootEvidence<'_>, Rejection> {
        let mut evidence = self.classify(topic, payload)?;
        if let BootEvidence::Identified(record) = &mut evidence
            && record.content == EventContent::Other
            && let Some(map) = Map::parse(record.stable.as_bytes())
            && map.text("mt") == Some("tlm")
        {
            record.content = event_content(&map);
        }
        Ok(evidence)
    }

    fn classify(&self, topic: &str, payload: &[u8]) -> Result<BootEvidence<'_>, Rejection> {
        let (kind, ring) = match self.suffix(topic) {
            Some("alm") => ("alm", Some(QueueRing::Event)),
            Some("evt") => ("evt", Some(QueueRing::Event)),
            Some("tlm/live" | "tlm/hist") => ("tlm", Some(QueueRing::Telemetry)),
            Some("diag") => ("diag", Some(QueueRing::Telemetry)),
            Some("recover") => ("recover", None),
            _ => return Err(Mismatch),
        };
        if !(512..=MAX_BYTES).contains(&self.max_payload) || payload.len() > self.max_payload {
            return Err(Format);
        }
        let Some(map) = Map::parse(payload) else {
            return Ok(BootEvidence::Damaged {
                reason: Damage::Malformed,
                ring,
                boot: None,
                sequence: None,
                stable: None,
            });
        };
        let boot = map.number("b").and_then(NonZeroU32::new);
        let sequence = map.number("sq");
        let Some(ring) = ring else {
            return Ok(self.recovery(&map, payload.len(), boot, sequence));
        };
        // Preserve admitted damage before interpreting version-specific kinds.
        let damaged = |reason| {
            Ok(BootEvidence::Damaged {
                reason,
                ring: Some(ring),
                boot,
                sequence,
                stable: Some(StableBytes::from_map(&map)?),
            })
        };
        if map.version().is_none() {
            return damaged(Damage::Version);
        }
        let (Some(boot), Some(sequence)) = (boot, sequence) else {
            return damaged(Damage::Identity);
        };
        let identity = EventIdentity {
            org: self.org,
            did: self.did,
            ring,
            boot,
            sequence,
        };
        if map.text("mt") != Some(kind)
            || !identity.matches_claims(&map)
            || (kind == "alm" && !crate::application::device_source(&map))
            || (kind == "evt" && !event_source(&map))
        {
            return damaged(Damage::Identity);
        }
        if kind == "tlm"
            && !matches!(
                (self.suffix(topic), map.get("h")),
                (Some("tlm/live"), None) | (Some("tlm/hist"), Some([0xf5]))
            )
        {
            return damaged(Damage::Publication);
        }
        if !matches!(map.get("h"), None | Some([0xf4 | 0xf5]))
            || (map.get("tp").is_some() && boot::utc(&map, "tp").is_none())
        {
            return damaged(Damage::Publication);
        }
        Ok(BootEvidence::Identified(BootRecord {
            identity,
            stable: StableBytes::from_map(&map)?,
            history: map.get("h") == Some(&[0xf5]),
            content: event_content(&map),
            published_ms: map
                .unsigned("tp")
                .map(i64::try_from)
                .transpose()
                .map_err(|_| Format)?,
        }))
    }
}

fn event_source(map: &Map<'_>) -> bool {
    map.text("src").is_some_and(|slot| {
        crate::state::slot(slot).is_some()
            && match map.text("k") {
                None | Some("device.boot") => slot == "dev",
                Some(key) => !key.starts_with("data."),
            }
    })
}

fn event_content(map: &Map<'_>) -> EventContent {
    if map.text("mt") == Some("tlm") {
        // Unsupported slots, forms and exhausted decoder bounds require
        // review. They cannot earn custody as a permanent rejection.
        // The entire stable envelope is available. Missing mandatory fields
        // cannot be repaired by publishing with a different clock or flag.
        if (map.get("p").is_none() && map.get("pos").is_none())
            || map.get("p") == Some(&[0x80])
            || boot::acquisition(map, "t0", "m0").is_none()
        {
            EventContent::InvalidApplication
        } else if crate::battery::decode(map).is_some() {
            EventContent::Battery
        } else {
            EventContent::Other
        }
    } else if map.text("mt") == Some("evt") && map.text("k").is_none_or(|key| key == "device.boot")
    {
        if boot::validate(map).is_some() {
            EventContent::Boot
        } else {
            EventContent::InvalidBoot
        }
    } else if crate::application::validate(map).is_none() {
        EventContent::InvalidApplication
    } else if map.text("mt") == Some("alm") {
        EventContent::DeviceAlarm
    } else {
        EventContent::Application
    }
}
