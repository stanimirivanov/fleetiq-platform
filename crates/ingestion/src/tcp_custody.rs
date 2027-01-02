//! `FleetIQ` TCP v2 custody after complete packet preflight. No socket authority.
use crate::ProtocolChannelId;
use fleetiq_domain::{AssetId, TenantId, UnixTimeMillis};
use fleetiq_protocol_sdk::record_wire::{RecordIdentity, RecordPins};
use sha2::{Digest, Sha256};
use std::{future::Future, num::NonZeroU32};

/// Trusted device scope and immutable original item, excluding its length.
/// Deliberately excludes all mutable session and arrival information.
#[derive(Clone, Copy)]
pub struct RecordCopy<'a> {
    tenant: &'a TenantId,
    device: &'a AssetId,
    body: &'a [u8],
    identity: RecordIdentity,
}

impl<'a> RecordCopy<'a> {
    /// Bind an already preflighted item to its authorized device. Check the
    /// identity again, including short but identifiable quarantine candidates.
    #[must_use]
    pub fn new(tenant: &'a TenantId, device: &'a AssetId, body: &'a [u8]) -> Option<Self> {
        let queue = *body.first()?;
        let boot = u32::from_be_bytes(body.get(4..8)?.try_into().ok()?);
        let sequence = u32::from_be_bytes(body.get(8..12)?.try_into().ok()?);
        if body.len() > 1024 || queue > 1 || boot == 0 {
            return None;
        }
        Some(Self {
            tenant,
            device,
            body,
            identity: RecordIdentity {
                queue,
                boot,
                sequence,
            },
        })
    }
    /// Authorized tenant.
    #[must_use]
    pub const fn tenant(self) -> &'a TenantId {
        self.tenant
    }
    /// Registered communication device.
    #[must_use]
    pub const fn device(self) -> &'a AssetId {
        self.device
    }
    /// Complete original bytes, including any opaque extensions.
    #[must_use]
    pub const fn body(self) -> &'a [u8] {
        self.body
    }
    /// Original queue, boot and sequence.
    #[must_use]
    pub const fn identity(self) -> RecordIdentity {
        self.identity
    }
    /// Persistent type fixed by the validated queue.
    #[must_use]
    pub const fn packet_type(self) -> u8 {
        0x11 - self.identity.queue
    }
    /// Section 5.1 receipt digest. This is only an index hint for custody.
    #[must_use]
    pub fn digest(self) -> [u8; 16] {
        let hash = Sha256::new()
            .chain_update([0xf1, 2, self.packet_type()])
            .chain_update(self.body)
            .finalize();
        let mut digest = [0; 16];
        for (out, byte) in digest.iter_mut().zip(hash) {
            *out = byte;
        }
        digest
    }
}

/// Host-selected package, execution fingerprint and route generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePin {
    /// Registered channel.
    pub channel: ProtocolChannelId,
    /// Channel selection revision.
    pub revision: NonZeroU32,
    /// Immutable reader admission.
    pub reader: RecordPins,
}

/// Trusted input for a new, independently validated, undisputed copy.
#[derive(Debug)]
pub struct Proposal {
    /// Verified numbering boundary. Zero requires proven original continuity.
    /// Missing history cannot authorize a new write.
    pub period: Option<u32>,
    /// Original arrival time, never a capture timestamp.
    pub received_at: UnixTimeMillis,
    /// Winning reader and route if this copy is new.
    pub pin: RoutePin,
}

/// First committed acceptance with pending interpretation. This evidence
/// cannot authorize a reply without a separate active-session check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Acceptance {
    /// Stable work key within this tenant and registered device.
    pub work_id: i64,
    /// Confirmed numbering boundary for the position.
    pub period: u32,
    /// Winning arrival time.
    pub received_at: UnixTimeMillis,
    /// Winning admission, including after reader changes.
    pub pin: RoutePin,
}

/// No proven terminal outcome. Withhold and resolve through a fresh lookup.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Withheld;

/// Application port for exact lookup and atomic pending-work acceptance.
/// Reset decisions and session fencing have separate owners.
pub trait RecordCustody: Send + Sync {
    /// Look up either committed disposition before decoding.
    /// # Errors
    /// Withhold when durable evidence cannot be verified.
    fn outcome<'a>(
        &'a self,
        copy: RecordCopy<'a>,
    ) -> impl Future<Output = Result<Option<Disposition>, Withheld>> + Send + 'a;

    /// Commit one member of a complete preflighted packet, retaining sibling
    /// claims on its position even if another member later fails.
    /// # Errors
    /// Withhold on invalid grouping, uncertain history or failed commit.
    fn settle<'a>(
        &'a self,
        packet: &'a [Claim<'a>],
        index: usize,
    ) -> impl Future<Output = Result<Disposition, Withheld>> + Send + 'a;

    /// Acceptance-only compatibility lookup. Quarantines return withheld.
    /// Resolve before invoking a decoder or allocating any provenance.
    /// # Errors
    /// Unavailable or inconsistent evidence is never a cache miss.
    fn lookup<'a>(
        &'a self,
        copy: RecordCopy<'a>,
    ) -> impl Future<Output = Result<Option<Acceptance>, Withheld>> + Send + 'a;
    /// Recheck under lock. A retry ignores all replacement proposal fields.
    /// # Errors
    /// Withhold for rivals, unknown history, failed or ambiguous commit.
    fn accept<'a>(
        &'a self,
        copy: RecordCopy<'a>,
        proposal: &'a Proposal,
    ) -> impl Future<Output = Result<Acceptance, Withheld>> + Send + 'a;
}

impl std::fmt::Debug for RecordCopy<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordCopy")
            .field("size", &self.body.len())
            .finish_non_exhaustive()
    }
}

/// Permanent record failure or evidence of conflicting claims.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reason {
    /// Identifiable record failed content validation.
    InvalidContent,
    /// Another body already owns the same original identity.
    ChangedBody,
    /// Multiple creating boots occupy a queue position.
    SequenceCollision,
}

/// Durable result for exactly one original item. Session fencing still applies.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Disposition {
    /// Accepted with pending work.
    Accepted {
        /// Digest of the original bytes.
        digest: [u8; 16],
        /// First committed work.
        work: Box<Acceptance>,
    },
    /// Permanently isolated from interpretation and live effects.
    Quarantined {
        /// Digest of the original bytes including damaged content.
        digest: [u8; 16],
        /// Immutable alert within this device.
        alert_id: i64,
        /// Original numbering boundary.
        period: u32,
        /// Permanent diagnosis.
        reason: Reason,
    },
}

/// Host diagnosis after whole-packet preflight. Transient errors never qualify.
#[derive(Clone, Copy, Debug)]
pub struct Claim<'a> {
    /// Original item.
    pub copy: RecordCopy<'a>,
    /// Authorized route and verified history.
    pub proposal: &'a Proposal,
    invalid: bool,
}

impl<'a> Claim<'a> {
    /// Recheck the bounded grouping before taking any lock or issuing work.
    /// # Errors
    /// Withhold for mixed scopes, mixed packet types or repeated identities.
    pub fn packet_member(packet: &[Self], index: usize) -> Result<Self, Withheld> {
        let claim = *packet.get(index).ok_or(Withheld)?;
        let copy = claim.copy;

        if packet.len() > 16 {
            return Err(Withheld);
        }
        for (i, item) in packet.iter().enumerate() {
            if item.copy.tenant() != copy.tenant()
                || item.copy.device() != copy.device()
                || item.copy.packet_type() != copy.packet_type()
                || packet
                    .iter()
                    .take(i)
                    .any(|p| p.copy.identity() == item.copy.identity())
            {
                return Err(Withheld);
            }
        }
        Ok(claim)
    }

    /// Independently validated item.
    #[must_use]
    pub const fn valid(copy: RecordCopy<'a>, proposal: &'a Proposal) -> Self {
        Self {
            copy,
            proposal,
            invalid: false,
        }
    }

    /// Permanent content error with readable identity.
    #[must_use]
    pub const fn invalid(copy: RecordCopy<'a>, proposal: &'a Proposal) -> Self {
        Self {
            copy,
            proposal,
            invalid: true,
        }
    }

    /// Short identifiable records are always permanent errors.
    #[must_use]
    pub fn invalid_content(self) -> bool {
        self.invalid || self.copy.body().len() < 24
    }
}
