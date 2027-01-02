//! Private record worker messages. No session state, custody decisions or replies.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Immutable selection supplied independently of the bytes being executed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordPins {
    /// Reviewed release name.
    pub package_id: String,
    /// Exact release version.
    pub package_version: String,
    /// SHA-256 of the entire component.
    pub digest: [u8; 32],
    /// Required world, never inferred from an artifact.
    pub world: String,
    /// Import and resource policy revision.
    pub policy: u32,
    /// Exact reader revision and locked runtime.
    pub execution: [u8; 32],
}

impl RecordPins {
    /// Construct review evidence from trusted release inputs, before selection.
    #[must_use]
    pub fn reviewed(package_id: String, package_version: String, artifact: &[u8]) -> Self {
        Self {
            package_id,
            package_version,
            digest: Sha256::digest(artifact).into(),
            world: "record-v1".into(),
            policy: 1,
            execution: Sha256::new()
                .chain_update(b"fleetiq-record-reader-1-policy-1\0")
                .chain_update(crate::replay_wire::replay_fingerprint())
                .finalize()
                .into(),
        }
    }
}

/// One private invocation after host framing.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordRequest {
    /// Persisted admission evidence.
    pub pins: RecordPins,
    /// Untrusted component bytes.
    pub artifact: Vec<u8>,
    /// Original complete packet.
    pub packet: Vec<u8>,
}

/// Untrusted persistent record identifier.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordIdentity {
    /// Queue byte.
    pub queue: u8,
    /// Original boot.
    pub boot: u32,
    /// Queue sequence, including zero.
    pub sequence: u32,
}

/// One proposed body range.
#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemProposal {
    /// Body offset from the preamble.
    pub offset: u16,
    /// Body length excluding the length prefix.
    pub size: u16,
    /// Present exactly for persistent data.
    pub key: Option<RecordIdentity>,
}

/// Untrusted response requiring host comparison against the original packet.
#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PacketProposal {
    /// Original message type.
    pub kind: u8,
    /// Body proposals in wire order.
    pub items: Vec<ItemProposal>,
}

impl std::fmt::Debug for RecordRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordRequest")
            .field("artifact_bytes", &self.artifact.len())
            .field("packet_bytes", &self.packet.len())
            .finish_non_exhaustive()
    }
}
