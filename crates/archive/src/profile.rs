//! Bounded checks for the owned v1 Parquet footer schema and PLAIN pages.
use crate::{CodecError, MAX_FIELD_BYTES};

mod footer;
pub(crate) use footer::{SCHEMA_NAME, check_footer_schema};

fn varint(mut value: u32, out: &mut Vec<u8>) {
    loop {
        let [low, ..] = (value & 127).to_le_bytes();
        value >>= 7;
        out.push(low | if value == 0 { 0 } else { 128 });
        if value == 0 {
            break;
        }
    }
}
fn header(rows: usize, bytes: usize) -> Result<Vec<u8>, CodecError> {
    let bytes = u32::try_from(bytes)
        .map_err(|_| CodecError::Evidence)?
        .checked_mul(2)
        .ok_or(CodecError::Evidence)?;
    let rows = u32::try_from(rows)
        .map_err(|_| CodecError::Evidence)?
        .checked_mul(2)
        .ok_or(CodecError::Evidence)?;
    let mut h = vec![0x15, 0, 0x15];
    varint(bytes, &mut h);
    h.push(0x15);
    varint(bytes, &mut h);
    h.extend([0x2c, 0x15]);
    varint(rows, &mut h);
    h.extend([0x15, 0, 0x15, 6, 0x15, 6, 0, 0]);
    Ok(h)
}
pub(crate) fn column(chunk: &[u8], rows: usize) -> Result<Vec<String>, CodecError> {
    if chunk.get(..3) != Some(&[0x15, 0, 0x15]) {
        return Err(CodecError::Evidence);
    }
    let mut encoded = 0_u32;
    for (end, shift) in (3..).zip((0..35).step_by(7)) {
        let byte = *chunk.get(end).ok_or(CodecError::Evidence)?;
        if shift == 28 && byte > 15 {
            return Err(CodecError::Evidence);
        }
        encoded |= u32::from(byte & 127) << shift;
        if byte & 128 == 0 {
            break;
        }
        if shift == 28 {
            return Err(CodecError::Evidence);
        }
    }
    if encoded & 1 != 0 {
        return Err(CodecError::Evidence);
    }
    let expected = header(
        rows,
        usize::try_from(encoded / 2).map_err(|_| CodecError::Evidence)?,
    )?;
    let mut data = chunk
        .strip_prefix(expected.as_slice())
        .ok_or(CodecError::Evidence)?;
    if data.len() != usize::try_from(encoded / 2).map_err(|_| CodecError::Evidence)? {
        return Err(CodecError::Evidence);
    }
    let mut result = Vec::with_capacity(rows);
    for _ in 0..rows {
        let (length, rest) = data.split_first_chunk().ok_or(CodecError::Evidence)?;
        let n = u32::from_le_bytes(*length);
        let n = usize::try_from(n).map_err(|_| CodecError::Evidence)?;
        let (value, remaining) = rest.split_at_checked(n).ok_or(CodecError::Evidence)?;
        if value.len() > MAX_FIELD_BYTES {
            return Err(CodecError::Limit);
        }
        result.push(
            std::str::from_utf8(value)
                .map_err(|_| CodecError::Evidence)?
                .to_owned(),
        );
        data = remaining;
    }
    if !data.is_empty() {
        return Err(CodecError::Evidence);
    }
    Ok(result)
}
