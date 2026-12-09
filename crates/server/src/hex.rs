//! Lowercase hexadecimal for opaque identifiers and digests.

pub(crate) fn encode(bytes: &[u8]) -> String {
    let mut result = String::new();
    append(&mut result, bytes);
    result
}

pub(crate) fn append(result: &mut String, bytes: &[u8]) {
    result.reserve(bytes.len().saturating_mul(2));
    for &byte in bytes {
        result.push(digit(byte >> 4));
        result.push(digit(byte & 0x0f));
    }
}

fn digit(nibble: u8) -> char {
    char::from(match nibble {
        0..=9 => b'0' + nibble,
        _ => b'a' + (nibble - 10),
    })
}
