//! Versioned internal process envelope, separate from the guest WIT contract.
//! Parents bound encoded bytes before parsing. Every field is untrusted again
//! when reconstructed into native protocol values; no replies cross this boundary.
use std::{fmt, sync::OnceLock};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use crate::process_output::{InvalidReplayOutput, ReplayOutput};

/// Conservative execution identity: reviewed policy plus exact locked dependencies.
/// A changed lock requires draining with the prior immutable runtime.
///
/// The result is cached per process, with concurrent first callers sharing one
/// lazy initialization.
#[must_use]
pub fn replay_fingerprint() -> [u8; 32] {
    static FINGERPRINT: OnceLock<[u8; 32]> = OnceLock::new();

    *FINGERPRINT.get_or_init(|| {
        let mut hash = Sha256::new();
        hash.update(b"fleetiq-replay-policy-2\0");
        hash.update(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../Cargo.lock"
        )));
        hash.finalize().into()
    })
}
/// Maximum JSON request bytes, including the eight-MiB artifact's numeric encoding.
pub const REPLAY_REQUEST_LIMIT: u64 = 48 * 1024 * 1024;
/// Maximum serialized execution result, before either endpoint parses it.
pub const REPLAY_RESPONSE_LIMIT: u64 = 2 * 1024 * 1024;
/// Version-one replay request; bytes travel only over private child stdin.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayRequest {
    /// Must equal 1, the private JSON envelope version.
    pub policy: u32,
    /// Exact host execution identity; incompatible workers must not execute it.
    pub execution: [u8; 32],
    /// Host-selected exact package identity.
    pub package_id: String,
    /// Host-selected immutable package version.
    pub package_version: String,
    /// runtime-v1 or identity-v1; must match durable admission evidence.
    pub world: String,
    /// Exact hash-verified component bytes.
    pub artifact: Vec<u8>,
    /// One complete frame.
    pub frame: Vec<u8>,
    /// Complete state before that frame.
    pub state: Vec<u8>,
}

impl fmt::Debug for ReplayRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReplayRequest")
            .field("policy", &self.policy)
            .field("artifact_len", &self.artifact.len())
            .field("frame_len", &self.frame.len())
            .field("state_len", &self.state.len())
            .finish_non_exhaustive()
    }
}
/// Successful replay effects. No reply or socket identity can be encoded here.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayResponse {
    /// Private JSON envelope version.
    pub policy: u32,
    /// Exact host execution identity; incompatible workers must not execute it.
    pub execution: [u8; 32],
    /// Complete successor checkpoint.
    pub state: Vec<u8>,
    /// Ordered source outputs, without host authority.
    pub outputs: Vec<ReplayOutput>,
}

impl fmt::Debug for ReplayResponse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReplayResponse")
            .field("policy", &self.policy)
            .field("state_len", &self.state.len())
            .field("output_count", &self.outputs.len())
            .finish_non_exhaustive()
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execution_identity_is_stable_and_incompatible_with_the_prior_policy() {
        let mut prior = Sha256::new();
        prior.update(b"fleetiq-replay-policy-1\0");
        prior.update(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../Cargo.lock"
        )));
        let prior: [u8; 32] = prior.finalize().into();
        assert_ne!(replay_fingerprint(), [0; 32]);
        assert_ne!(replay_fingerprint(), prior);
        assert_eq!(replay_fingerprint(), replay_fingerprint());
    }
}
