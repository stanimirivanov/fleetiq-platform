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
    /// Permanent failure independent of replaceable publication fields.
    InvalidBoot,
    /// Original queue bytes. Only quarantine is permitted.
    Stored,
    /// Unreadable stable bytes inside an independently verified envelope.
    Unreadable,
    /// Compare against an existing winner only. Never reserve a key.
    Other,
}

/// Original record identity and comparison evidence, independent of guest success.
pub struct BootRecord<'a> {
    identity: EventIdentity<'a>,
    history: bool,
    stable: StableBytes,
    content: EventContent,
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
        if !self.matches_topic(topic) {
            return Err(Mismatch);
        }
        if !(512..=MAX_BYTES).contains(&self.max_payload) || payload.len() > self.max_payload {
            return Err(Format);
        }
        let Some(map) = Map::parse(payload) else {
            return Ok(BootEvidence::Damaged {
                reason: Damage::Malformed,
                ring: topic.ends_with("/evt").then_some(QueueRing::Event),
                boot: None,
                sequence: None,
                stable: None,
            });
        };
        let boot = map.number("b").and_then(NonZeroU32::new);
        let sequence = map.number("sq");
        if topic.ends_with("/recover") {
            return Ok(self.recovery(&map, payload.len(), boot, sequence));
        }
        // Preserve admitted damage before interpreting version-specific kinds.
        let damaged = |reason| {
            Ok(BootEvidence::Damaged {
                reason,
                ring: Some(QueueRing::Event),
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
        if map.text("mt") != Some("evt")
            || map.text("src") != Some("dev")
            || [("org", self.org), ("did", self.did), ("ring", "e")]
                .iter()
                .any(|&(key, expected)| map.get(key).is_some() && map.text(key) != Some(expected))
        {
            return damaged(Damage::Identity);
        }
        if !matches!(map.get("h"), None | Some([0xf4 | 0xf5]))
            || (map.get("tp").is_some() && boot::utc(&map, "tp").is_none())
        {
            return damaged(Damage::Publication);
        }
        Ok(BootEvidence::Identified(BootRecord {
            identity: EventIdentity {
                org: self.org,
                did: self.did,
                ring: QueueRing::Event,
                boot,
                sequence,
            },
            stable: StableBytes::from_map(&map)?,
            history: map.get("h") == Some(&[0xf5]),
            content: event_content(&map),
        }))
    }
}

fn event_content(map: &Map<'_>) -> EventContent {
    if map.text("k").is_some_and(|kind| kind != "device.boot") {
        EventContent::Other
    } else if boot::validate(map).is_some() {
        EventContent::Boot
    } else {
        EventContent::InvalidBoot
    }
}
