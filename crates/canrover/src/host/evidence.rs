//! Distinguish a bad stable record from damage to this publication alone.
use super::{
    BootProfile, EventIdentity, Format, MAX_BYTES, Map, Mismatch, Rejection, StableBytes, boot,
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
        /// Readable creating boot, without authority.
        boot: Option<NonZeroU32>,
        /// Readable sequence, without authority.
        sequence: Option<u32>,
        /// Complete stable input when unambiguous.
        stable: Option<StableBytes>,
    },
    /// A verified ring E key and complete stable content.
    Identified(BootRecord<'a>),
}

/// Original boot identity and comparison evidence, independent of guest success.
pub struct BootRecord<'a> {
    identity: EventIdentity<'a>,
    history: bool,
    stable: StableBytes,
    permanent: bool,
}

impl BootRecord<'_> {
    /// Original event identity within the caller's commissioned device.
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

    /// Only stable boot content can establish a permanent failure.
    pub fn permanently_invalid(&self) -> bool {
        self.permanent
    }

    /// Encode this copy's receipt only after durable rejection or conflict.
    pub fn quarantined_receipt(&self) -> Vec<u8> {
        self.identity.receipt(b"kquarantined", &self.stable)
    }
}

impl BootProfile<'_> {
    /// Inspect original bytes independently of a child rejection. An otherwise
    /// valid record still needs a successful [live turn](Self::validate_live).
    /// # Errors
    /// Rejects uncommissioned topics, excessive input and other event kinds
    /// outside this boot-only service. Never quarantine a missing decoder.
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
                boot: None,
                sequence: None,
                stable: None,
            });
        };
        let boot = map.number("b").and_then(NonZeroU32::new);
        let sequence = map.number("sq");
        let damaged = |reason| {
            Ok(BootEvidence::Damaged {
                reason,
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
        if map.text("k").is_some_and(|kind| kind != "device.boot") {
            return Err(Format);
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
                boot,
                sequence,
            },
            stable: StableBytes::from_map(&map)?,
            history: map.get("h") == Some(&[0xf5]),
            permanent: boot::validate(&map).is_none(),
        }))
    }
}
