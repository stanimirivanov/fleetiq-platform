//! Import-free decoder for the provisional synthetic MQTT gateway v1 payload.
//! The opaque event key stays in the original host-owned frame.
#[cfg(target_arch = "wasm32")]
mod component;

/// Decode one complete application payload with no session history.
/// The returned identifier is untrusted wire evidence only.
#[cfg(any(target_arch = "wasm32", test))]
fn decode<'a>(frame: &'a [u8], state: &[u8]) -> Option<(&'a str, i32)> {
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

#[cfg(test)]
mod tests {
    use super::decode;

    fn frame(identifier: &[u8], count: [u8; 4]) -> Vec<u8> {
        let mut bytes = b"\x01abcdefghijklmnop".to_vec();
        bytes.push(u8::try_from(identifier.len()).unwrap());
        bytes.extend(identifier);
        bytes.extend(count);
        bytes
    }

    #[test]
    fn accepts_identifier_and_signed_big_endian_count_limits() {
        for (identifier, bytes, expected) in [
            ("0", [0x80, 0, 0, 0], i32::MIN),
            (
                "abcdefghijklmnopqrstuvwxyz012345",
                [0x7f, 0xff, 0xff, 0xff],
                i32::MAX,
            ),
        ] {
            assert_eq!(
                decode(&frame(identifier.as_bytes(), bytes), &[]),
                Some((identifier, expected))
            );
        }
    }

    #[test]
    fn requires_a_single_stateless_frame_with_a_valid_identifier() {
        for identifier in [b"".as_slice(), &[b'x'; 33], b"G", b"_", b"\xff"] {
            assert_eq!(decode(&frame(identifier, [0; 4]), &[]), None);
        }
        let valid = frame(b"gw01", [0; 4]);
        assert_eq!(decode(&valid, &[1]), None);
        assert_eq!(decode(&valid[..valid.len() - 1], &[]), None);
        for (offset, value) in [(0, 2), (17, 3), (17, 5)] {
            let mut malformed = valid.clone();
            malformed[offset] = value;
            assert_eq!(decode(&malformed, &[]), None);
        }
        let mut trailing = valid;
        trailing.push(0);
        assert_eq!(decode(&trailing, &[]), None);
    }
}
