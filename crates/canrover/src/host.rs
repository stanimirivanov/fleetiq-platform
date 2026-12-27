//! Host verification uses the immutable input, never a guest reconstruction.
use crate::{
    boot,
    cbor::{MAX_BYTES, Map},
};
use fleetiq_protocol_sdk::{
    live_wire::{LiveRequest, LiveResponse},
    replay_wire::replay_fingerprint,
};
use sha2::{Digest, Sha256};
use std::fmt;

/// No rejection authorizes settlement, quarantine or a receipt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rejection {
    /// Malformed, unsupported or oversized publication.
    Format,
    /// Wrong topic, claim or selected package.
    Mismatch,
    /// Partial processing, incompatible execution or a forbidden proposal.
    InvalidTurn,
}

use Rejection::{Format, InvalidTurn, Mismatch};

/// Full comparison input. The digest alone cannot establish equality.
#[derive(PartialEq, Eq)]
pub struct StableBytes(Vec<u8>);

impl StableBytes {
    /// Check deterministic encoding and publication fields only. This does
    /// not establish message semantics, identity, admission or authority.
    /// # Errors
    /// Rejects invalid CBOR, excessive depth or bytes, or ill-typed `tp` or `h`.
    pub fn from_publication(bytes: &[u8]) -> Result<Self, Rejection> {
        Self::from_map(&Map::publication(bytes).ok_or(Format)?)
    }

    fn from_map(map: &Map<'_>) -> Result<Self, Rejection> {
        let count = map.0.len()
            - usize::from(map.get("tp").is_some())
            - usize::from(map.get("h").is_some());
        // The entire publication fits in 16 KiB, so even one-byte items
        // cannot require a wider map count.
        let mut bytes = Vec::new();
        match count {
            0..=23 => bytes.push(0xa0 | u8::try_from(count).map_err(|_| Format)?),
            24..=255 => bytes.extend([0xb8, u8::try_from(count).map_err(|_| Format)?]),
            _ => {
                bytes.push(0xb9);
                bytes.extend(u16::try_from(count).map_err(|_| Format)?.to_be_bytes());
            }
        }
        for pair in &map.0 {
            if !matches!(pair.name, "tp" | "h") {
                bytes.extend_from_slice(pair.encoded);
            }
        }
        Ok(Self(bytes))
    }

    /// The complete deterministic map after removing top-level publication fields.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// First sixteen binary SHA-256 bytes in output order.
    pub fn digest(&self) -> [u8; 16] {
        let hash: [u8; 32] = Sha256::digest(&self.0).into();
        let mut digest = [0; 16];
        for (byte, source) in digest.iter_mut().zip(hash) {
            *byte = source;
        }
        digest
    }
}

/// Host-selected assignment and admitted artifact for the synthetic boot profile.
/// The caller verifies the tenant, release and current broker grant separately.
pub struct BootProfile<'a> {
    /// Commissioned organisation, never a tenant identifier.
    pub org: &'a str,
    /// Registered device client ID.
    pub did: &'a str,
    /// Commissioned `lim.maxp` in bytes.
    pub max_payload: usize,
    /// Independent SHA-256 of the admitted identity-v1 release.
    pub artifact_sha256: [u8; 32],
}

/// Evidence for the caller's exact input. Carries no effect authority.
pub struct BootEvent<'a> {
    org: &'a str,
    did: &'a str,
    boot: u32,
    sequence: u32,
    history: bool,
    publication: &'a [u8],
    stable: StableBytes,
}

impl BootEvent<'_> {
    /// Original organisation, device, derived event ring, creating boot and sequence.
    pub fn identity(&self) -> (&str, &str, &str, u32, u32) {
        (self.org, self.did, "e", self.boot, self.sequence)
    }

    /// Whether this publication explicitly marks backlog.
    pub fn history(&self) -> bool {
        self.history
    }

    /// Complete original evidence, including publication and time fields.
    pub fn publication(&self) -> &[u8] {
        self.publication
    }

    /// Full duplicate-comparison bytes and receipt digest.
    pub fn stable(&self) -> &StableBytes {
        &self.stable
    }
}

impl BootProfile<'_> {
    fn matches_topic(&self, topic: &str) -> bool {
        (2..=16).contains(&self.org.len())
            && self
                .org
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && (3..=32).contains(&self.did.len())
            && !self.did.starts_with('-')
            && self
                .did
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
            && topic == format!("fms/v1/{}/dev/{}/evt", self.org, self.did)
    }

    /// Validate one commissioned, non-retained `QoS` 1 event after the live
    /// child returns. Call only after transport and route authorization.
    /// # Errors
    /// Denies mismatched scope, malformed bytes and any guest effects.
    pub fn validate_live<'a>(
        &'a self,
        topic: &str,
        request: &'a LiveRequest,
        response: LiveResponse,
    ) -> Result<BootEvent<'a>, Rejection> {
        let turn = response.turn.ok_or(InvalidTurn)?;
        if request.policy != 1
            || request.execution != replay_fingerprint()
            || request.execution != response.execution
            || request.identify
            || !request.state.is_empty()
            || turn.consumed != request.unread.len()
            || turn.identity.is_some()
            || !turn.outputs.is_empty()
            || !turn.state.is_empty()
            || !turn.replies.is_empty()
        {
            return Err(InvalidTurn);
        }
        if !(512..=MAX_BYTES).contains(&self.max_payload) || request.unread.len() > self.max_payload
        {
            return Err(Format);
        }
        if !self.matches_topic(topic)
            || request.package_id != "canrover.fms"
            || request.package_version != "1"
            || request.artifact.is_empty()
            || request.artifact.len() > 8 * 1024 * 1024
            || Sha256::digest(&request.artifact).as_slice() != self.artifact_sha256
        {
            return Err(Mismatch);
        }
        let map = Map::publication(&request.unread).ok_or(Format)?;
        boot::validate(&map).ok_or(Format)?;
        if map.text("org").is_some_and(|org| org != self.org)
            || map.text("did").is_some_and(|did| did != self.did)
        {
            return Err(Mismatch);
        }
        Ok(BootEvent {
            org: self.org,
            did: self.did,
            boot: map.number("b").ok_or(Format)?,
            sequence: map.number("sq").ok_or(Format)?,
            history: map.get("h") == Some(&[0xf5]),
            publication: &request.unread,
            stable: StableBytes::from_map(&map)?,
        })
    }
}

macro_rules! redacted {
    ($($name:ty),+) => {$(
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name)).finish_non_exhaustive()
            }
        }
    )+};
}
redacted!(BootEvent<'_>, BootProfile<'_>, StableBytes);
