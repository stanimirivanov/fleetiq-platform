//! Host verification uses the immutable input, never a guest reconstruction.
mod application;
mod battery;
mod evidence;
use crate::{
    QueueRing, boot,
    cbor::{MAX_BYTES, Map},
};
pub use application::{ApplicationKind, ApplicationRecord};
pub use battery::{BatteryEvidence, TelemetryDelivery};
pub use evidence::{BootEvidence, BootRecord, Damage, EventContent};
use fleetiq_protocol_sdk::{
    live_wire::{LiveRequest, LiveResponse},
    replay_wire::replay_fingerprint,
};
use sha2::{Digest, Sha256};
use std::{fmt, num::NonZeroU32};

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
        let count = map.stable_pairs().count();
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
        for pair in map.stable_pairs() {
            bytes.extend_from_slice(pair);
        }
        Ok(Self(bytes))
    }

    /// Exact comparison input, including opaque bytes for stored recovery.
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

/// Original queue key within a tenant's registered device assignment.
/// Ordinary events always use E. Recovery also identifies T records.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct EventIdentity<'a> {
    org: &'a str,
    did: &'a str,
    ring: QueueRing,
    boot: NonZeroU32,
    sequence: u32,
}

impl EventIdentity<'_> {
    /// Commissioned topic organisation.
    pub fn organisation(&self) -> &str {
        self.org
    }

    /// Registered device client ID.
    pub fn device_id(&self) -> &str {
        self.did
    }

    /// Wire name of the original ring.
    pub const fn ring(&self) -> &'static str {
        match self.ring {
            QueueRing::Event => "e",
            QueueRing::Telemetry => "t",
        }
    }

    /// Original queue, independent of the delivery topic.
    pub const fn queue_ring(&self) -> QueueRing {
        self.ring
    }

    /// Boot in which the device created the record.
    pub fn boot(&self) -> NonZeroU32 {
        self.boot
    }

    /// Original sequence within the original queue.
    pub fn sequence(&self) -> u32 {
        self.sequence
    }
}

/// Evidence for the caller's exact input. Carries no effect authority.
pub struct BootEvent<'a> {
    identity: EventIdentity<'a>,
    history: bool,
    publication: &'a [u8],
    stable: StableBytes,
}

impl BootEvent<'_> {
    /// Original organisation, device, derived event ring, creating boot and sequence.
    pub fn identity(&self) -> EventIdentity<'_> {
        self.identity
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

    /// Verify the winner's wire evidence, including its own publication fields.
    /// All claims, extensions and the event identity are part of stable bytes.
    pub fn matches_original(&self, publication: &[u8], history: bool) -> bool {
        let Some(map) = Map::publication(publication) else {
            return false;
        };
        if map.text("mt") == Some("recover") {
            return !history && self.matches_recovery(&map, publication.len());
        }
        crate::application::validate(&map).is_some()
            && history == (map.get("h") == Some(&[0xf5]))
            && StableBytes::from_map(&map).is_ok_and(|bytes| bytes == self.stable)
    }

    /// Encode one deterministic FMS v1 receipt. Only the current live host may
    /// publish it after confirming the complete transaction and reauthorizing.
    pub fn accepted_receipt(&self) -> Vec<u8> {
        self.identity
            .receipt(ReceiptOutcome::Accepted, &self.stable)
    }
}

#[derive(Clone, Copy)]
enum ReceiptOutcome {
    Accepted,
    Quarantined,
}

impl EventIdentity<'_> {
    fn receipt(self, outcome: ReceiptOutcome, stable: &StableBytes) -> Vec<u8> {
        // Canonical key order: mt, pv, acks. No publication fields on an ack.
        let mut bytes = b"\xa3bmtcackbpv\x82\x01\x00dacks\x81\x85a".to_vec();
        bytes.extend(self.ring().as_bytes());
        push_uint(&mut bytes, self.boot.get());
        push_uint(&mut bytes, self.sequence);
        bytes.extend_from_slice(match outcome {
            ReceiptOutcome::Accepted => b"haccepted",
            ReceiptOutcome::Quarantined => b"kquarantined",
        });
        bytes.push(0x50);
        bytes.extend(stable.digest());
        bytes
    }
}

fn push_uint(bytes: &mut Vec<u8>, value: u32) {
    let [a, b, c, d] = value.to_be_bytes();
    match value {
        0..=23 => bytes.push(d),
        24..=255 => bytes.extend([0x18, d]),
        256..=65535 => bytes.extend([0x19, c, d]),
        _ => bytes.extend([0x1a, a, b, c, d]),
    }
}

impl BootProfile<'_> {
    fn suffix<'a>(&self, topic: &'a str) -> Option<&'a str> {
        ((2..=16).contains(&self.org.len())
            && self
                .org
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && (3..=32).contains(&self.did.len())
            && !self.did.starts_with('-')
            && self
                .did
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-'))
        .then_some(())?;
        topic.strip_prefix(&format!("fms/v1/{}/dev/{}/", self.org, self.did))
    }

    /// Check the exact retained topic, claims, major and complete original bytes.
    /// Require a successful isolated turn separately before applying this state.
    /// # Errors
    /// Returns only a bounded damage category, never device identifiers.
    pub fn snapshot(&self, topic: &str, payload: &[u8]) -> Result<crate::Snapshot, Damage> {
        self.snapshot_with_alarms(topic, payload)
            .map(|(snapshot, _)| snapshot)
    }

    /// Check the full status and its active device alarm set together.
    /// Only non-Will status can supply a replacement set, even an empty one.
    /// # Errors
    /// Returns the same bounded damage categories as [`Self::snapshot`].
    pub fn snapshot_with_alarms<'a>(
        &self,
        topic: &str,
        payload: &'a [u8],
    ) -> Result<(crate::Snapshot, Option<crate::AlarmSnapshot<'a>>), Damage> {
        let Some(suffix @ ("meta" | "status")) = self.suffix(topic) else {
            return Err(Damage::Identity);
        };
        if !(512..=MAX_BYTES).contains(&self.max_payload) || payload.len() > self.max_payload {
            return Err(Damage::Malformed);
        }
        let map = Map::parse(payload).ok_or(Damage::Malformed)?;
        map.version().ok_or(Damage::Version)?;
        if map.text("mt") != Some(suffix)
            || map.text("did") != Some(self.did)
            || (map.get("org").is_some() && map.text("org") != Some(self.org))
        {
            return Err(Damage::Identity);
        }
        crate::state::validate(&map).ok_or(Damage::Publication)
    }

    /// Verify the assigned package and complete, effect-free guest response.
    /// This alone proves nothing about the original publication's content.
    /// # Errors
    /// Denies incompatible execution, proposals, scope and resource limits.
    pub fn verify_turn(
        &self,
        topic: &str,
        request: &LiveRequest,
        response: LiveResponse,
    ) -> Result<(), Rejection> {
        let turn = response.turn.ok_or(InvalidTurn)?;
        self.verify_request(topic, request, response.execution, turn.consumed)?;
        if turn.identity.is_some()
            || !turn.outputs.is_empty()
            || !turn.state.is_empty()
            || !turn.replies.is_empty()
        {
            return Err(InvalidTurn);
        }
        Ok(())
    }

    /// Check the exact commissioned component and complete stateless frame.
    /// # Errors
    /// Denies mismatched scope, limits or execution identity.
    pub fn verify_request(
        &self,
        topic: &str,
        request: &LiveRequest,
        execution: [u8; 32],
        consumed: usize,
    ) -> Result<(), Rejection> {
        self.verify_execution(request, execution, consumed)?;
        if matches!(
            self.suffix(topic),
            Some("evt" | "alm" | "diag" | "recover" | "status" | "meta" | "tlm/live" | "tlm/hist")
        ) {
            Ok(())
        } else {
            Err(Mismatch)
        }
    }

    fn verify_execution(
        &self,
        request: &LiveRequest,
        execution: [u8; 32],
        consumed: usize,
    ) -> Result<(), Rejection> {
        self.verify_invocation(request, execution, consumed, &[])
    }

    fn verify_invocation(
        &self,
        request: &LiveRequest,
        execution: [u8; 32],
        consumed: usize,
        initial_state: &[u8],
    ) -> Result<(), Rejection> {
        if request.policy != 1
            || request.execution != replay_fingerprint()
            || request.execution != execution
            || request.identify
            || request.state != initial_state
            || consumed == 0
            || consumed != request.unread.len()
        {
            return Err(InvalidTurn);
        }
        if !(512..=MAX_BYTES).contains(&self.max_payload) || request.unread.len() > self.max_payload
        {
            return Err(Format);
        }
        if request.package_id != "canrover.fms"
            || request.package_version != "1"
            || request.artifact.is_empty()
            || request.artifact.len() > 8 * 1024 * 1024
            || Sha256::digest(&request.artifact).as_slice() != self.artifact_sha256
        {
            return Err(Mismatch);
        }
        Ok(())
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
        let Some(kind @ ("evt" | "alm" | "diag")) = self.suffix(topic) else {
            return Err(Mismatch);
        };
        self.verify_turn(topic, request, response)?;
        let map = Map::publication(&request.unread).ok_or(Format)?;
        crate::application::validate(&map).ok_or(Format)?;
        if map.text("mt") != Some(kind) {
            return Err(Mismatch);
        }
        if map.text("org").is_some_and(|org| org != self.org)
            || map.text("did").is_some_and(|did| did != self.did)
        {
            return Err(Mismatch);
        }
        Ok(BootEvent {
            identity: EventIdentity {
                org: self.org,
                did: self.did,
                ring: if matches!(kind, "evt" | "alm") {
                    QueueRing::Event
                } else {
                    QueueRing::Telemetry
                },
                boot: map.number("b").and_then(NonZeroU32::new).ok_or(Format)?,
                sequence: map.number("sq").ok_or(Format)?,
            },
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
redacted!(
    crate::battery::Layout<'_>,
    crate::battery::DenseRow<'_>,
    BatteryEvidence<'_>,
    ApplicationKind<'_>,
    ApplicationRecord<'_>,
    EventIdentity<'_>,
    BootEvent<'_>,
    BootRecord<'_>,
    BootEvidence<'_>,
    BootProfile<'_>,
    StableBytes
);
