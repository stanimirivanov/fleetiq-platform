//! Import-free decoder for the provisional synthetic MQTT gateway v1 payload.
//! The opaque event key stays in the original host-owned frame.
#[cfg(target_arch = "wasm32")]
mod component;

/// Decode one complete application payload with no session history.
/// The returned identifier is untrusted wire evidence only.
pub fn decode<'a>(frame: &'a [u8], state: &[u8]) -> Option<(&'a str, i32)> {
    if !state.is_empty() || !(23..=54).contains(&frame.len()) {
        return None;
    }
    let [1, rest @ ..] = frame else { return None };
    let [length, bytes @ ..] = rest.get(16..)? else {
        return None;
    };
    let (identifier, count) = bytes.split_at_checked(usize::from(*length))?;
    if !identifier
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return None;
    }
    Some((
        std::str::from_utf8(identifier).ok()?,
        i32::from_be_bytes(count.try_into().ok()?),
    ))
}
