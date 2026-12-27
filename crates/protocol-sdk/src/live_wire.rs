//! Closed private live-child envelope. Unlike replay, this carries gated proposals.
//! Neither a proposed identity nor a serialized reply grants transport authority.
use crate::process_output::ReplayOutput;
use std::fmt;

use serde::{Deserialize, Serialize};
/// Bounded unread input and exact host-selected content, sent over private stdin.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveRequest {
    /// Must equal 1, the private JSON envelope version.
    pub policy: u32,
    /// Exact execution identity shared with recovery.
    pub execution: [u8; 32],
    /// Host-selected immutable package name.
    pub package_id: String,
    /// Host-selected immutable package version.
    pub package_version: String,
    /// Exact component bytes; the parent verifies their catalogue digest.
    pub artifact: Vec<u8>,
    /// At most 64 KiB of unread socket data, possibly fragmented or coalesced.
    pub unread: Vec<u8>,
    /// Complete pre-turn state, at most 16 KiB.
    pub state: Vec<u8>,
    /// True only before the connection has a host-resolved registered identity.
    pub identify: bool,
}

impl fmt::Debug for LiveRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LiveRequest")
            .field("policy", &self.policy)
            .field("artifact_len", &self.artifact.len())
            .field("unread_len", &self.unread.len())
            .field("state_len", &self.state.len())
            .field("identify", &self.identify)
            .finish_non_exhaustive()
    }
}
/// Opt in to a distinct processing rejection for a complete stateless frame.
/// Standard live requests keep their existing closed request and response.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassifiedRequest<T> {
    /// Identical execution policy and budgets to an ordinary live request.
    pub classify: T,
}

/// Only an admitted component's explicit processing rejection can carry a code.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum LiveDisposition {
    /// Normal result including incomplete framing.
    Processed(LiveResponse),
    /// No effects. The parent still verifies the original bytes independently.
    PackageRejected {
        /// Execution identity to verify against the parent's request.
        execution: [u8; 32],
        /// Complete frame length checked by both child and parent.
        consumed: usize,
        /// Bounded package error, never text or an instruction to settle.
        code: u32,
    },
}

impl fmt::Debug for LiveDisposition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Processed(response) => response.fmt(formatter),
            Self::PackageRejected { .. } => formatter.write_str("PackageRejected"),
        }
    }
}

/// A bounded proposal; the parent must restage and enforce its durability flag.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveReply {
    /// Nonempty bytes, bounded individually and in aggregate by both processes.
    pub bytes: Vec<u8>,
    /// True requires confirmed raw acceptance before transport delivery.
    pub durable: bool,
}

impl fmt::Debug for LiveReply {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LiveReply")
            .field("byte_len", &self.bytes.len())
            .field("durable", &self.durable)
            .finish_non_exhaustive()
    }
}
/// Results never contain host tenant/device authority or a socket handle.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveResponse {
    /// Must match the requesting host's execution identity.
    pub execution: [u8; 32],
    /// None means framing needs more bytes and has no effects.
    pub turn: Option<LiveTurn>,
}

impl fmt::Debug for LiveResponse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LiveResponse")
            .field("turn", &self.turn)
            .finish_non_exhaustive()
    }
}
/// One complete prefix and validated, still untrusted processing proposals.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiveTurn {
    /// Exact nonzero prefix length, bounded by the parent's unread buffer.
    pub consumed: usize,
    /// First-turn claim only: identifier kind and exact value.
    pub identity: Option<(String, String)>,
    /// Complete successor state.
    pub state: Vec<u8>,
    /// Ordered source outputs; trusted provenance is assembled by the parent.
    pub outputs: Vec<ReplayOutput>,
    /// Ordered proposals, never evidence of successful socket delivery.
    pub replies: Vec<LiveReply>,
}

impl fmt::Debug for LiveTurn {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LiveTurn")
            .field("consumed", &self.consumed)
            .field("has_identity", &self.identity.is_some())
            .field("state_len", &self.state.len())
            .field("output_count", &self.outputs.len())
            .field("reply_count", &self.replies.len())
            .finish_non_exhaustive()
    }
}
