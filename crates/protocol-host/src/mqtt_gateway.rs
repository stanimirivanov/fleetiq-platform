//! Trusted proposal checks for the provisional synthetic MQTT gateway profile.
//! The caller owns isolated execution, admission, routing and authorization.
//! A matching claim is evidence only and must still resolve to the mapped asset.
use fleetiq_protocol_sdk::{
    DecodedOutput, DecodedValue, DeviceIdentityClaim, ObservationQuality,
    live_wire::{LiveRequest, LiveResponse},
    replay_wire::{ReplayOutput, ReplayRequest, ReplayResponse, replay_fingerprint},
};

/// Closed failure classes. Do not log payloads, identifiers or guest diagnostics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GatewayRejection {
    /// The original payload violates the frozen v1 format.
    Format,
    /// The invocation or proposal violates the profile.
    InvalidTurn,
    /// The claim disagrees with the frame or trusted binding. Deny authorization.
    IdentityMismatch,
}

use GatewayRejection::{Format, IdentityMismatch, InvalidTurn};

// Independently verify the original bytes. The guest cannot supply the expected
// length, identity or reading used to decide whether to accept its own proposal.
fn expected(frame: &[u8]) -> Result<(&[u8], i32), GatewayRejection> {
    if frame.first() != Some(&1) || !(23..=54).contains(&frame.len()) {
        return Err(Format);
    }
    let (body, count) = frame.split_last_chunk::<4>().ok_or(Format)?;
    let (length, identifier) = body.get(17..).and_then(<[u8]>::split_first).ok_or(Format)?;
    if usize::from(*length) != identifier.len()
        || !identifier
            .iter()
            .all(|byte| matches!(byte,b'a'..=b'z' | b'0'..=b'9'))
    {
        return Err(Format);
    }
    Ok((identifier, i32::from_be_bytes(*count)))
}

fn reading(outputs: Vec<ReplayOutput>, count: i32) -> Result<DecodedOutput, GatewayRejection> {
    let [output]: [_; 1] = outputs.try_into().map_err(|_| InvalidTurn)?;
    let output = output.into_output().map_err(|_| InvalidTurn)?;
    if output.endpoint_id().as_str() != "gateway"
        || output.signal_id().as_str() != "count"
        || output.value() != &DecodedValue::Integer(i64::from(count))
        || output.quality() != ObservationQuality::Good
        || output.source_unit().is_some()
        || output.device_recorded_at().is_some()
    {
        return Err(InvalidTurn);
    }
    Ok(output)
}

/// Check one isolated identifying turn against its original input and the
/// gateway identifier from a trusted binding. No proposed effects escape on error.
///
/// # Errors
/// Returns a closed rejection for malformed input, forbidden effects or identity disagreement.
pub fn validate_live(
    request: &LiveRequest,
    response: LiveResponse,
    mapped_identifier: &str,
) -> Result<(DeviceIdentityClaim, DecodedOutput), GatewayRejection> {
    let (identifier, count) = expected(&request.unread)?;
    let turn = response.turn.ok_or(InvalidTurn)?;
    if request.policy != 1
        || request.execution != replay_fingerprint()
        || response.execution != request.execution
        || !request.identify
        || !request.state.is_empty()
        || turn.consumed != request.unread.len()
        || !turn.state.is_empty()
        || !turn.replies.is_empty()
    {
        return Err(InvalidTurn);
    }
    let (kind, value) = turn.identity.ok_or(InvalidTurn)?;
    if kind != "gateway" || value.as_bytes() != identifier || value != mapped_identifier {
        return Err(IdentityMismatch);
    }
    let claim = DeviceIdentityClaim::new(kind, value).map_err(|_| InvalidTurn)?;
    Ok((claim, reading(turn.outputs, count)?))
}

/// Check replay of previously admitted, live-validated work against its pinned frame.
/// Replay has no claim or reply channel and never authorizes transport effects.
///
/// # Errors
/// Rejects an incompatible worker, invalid input, state or divergent observation.
pub fn validate_replay(
    request: &ReplayRequest,
    response: ReplayResponse,
) -> Result<DecodedOutput, GatewayRejection> {
    let (_, count) = expected(&request.frame)?;
    if request.policy != 1
        || request.world != "identity-v1"
        || request.execution != replay_fingerprint()
        || response.policy != request.policy
        || response.execution != request.execution
        || !request.state.is_empty()
        || !response.state.is_empty()
    {
        return Err(InvalidTurn);
    }
    reading(response.outputs, count)
}
