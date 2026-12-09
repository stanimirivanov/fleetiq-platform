//! Compact Thrift footer preflight for the exact v1 writer profile.
use super::varint;
use crate::{ArchiveError, wire};

const MAX_NESTING: u8 = 8;

pub(crate) const SCHEMA_NAME: &str = "fleetiq_history_v1";

pub(crate) fn check_footer_schema(footer: &[u8]) -> Result<(), ArchiveError> {
    // The compact Thrift v1 writer emits FileMetaData.version (i32 = 1), then
    // FileMetaData.schema (a long list of structs). Its root has only a name and
    // a child count. These bytes are identical in both released v1 writers.
    let count = u32::try_from(wire::NAMES.len()).map_err(|_| ArchiveError)?;
    let mut prefix = vec![0x15, 2, 0x19, 0xfc];
    varint(count + 1, &mut prefix);
    prefix.push(0x48); // SchemaElement.name (field 4, binary)
    varint(
        u32::try_from(SCHEMA_NAME.len()).map_err(|_| ArchiveError)?,
        &mut prefix,
    );
    prefix.extend(SCHEMA_NAME.as_bytes());
    prefix.push(0x15); // SchemaElement.num_children (field 5, i32)
    varint(count * 2, &mut prefix);
    prefix.push(0); // End of root SchemaElement
    for name in wire::NAMES {
        // Physical BYTE_ARRAY (6), repetition REQUIRED (0), then the name.
        prefix.extend([0x15, 12, 0x25, 0, 0x18]);
        varint(
            u32::try_from(name.len()).map_err(|_| ArchiveError)?,
            &mut prefix,
        );
        prefix.extend(name.as_bytes());
        // Converted type UTF8 (0), then end of the leaf SchemaElement.
        prefix.extend([0x25, 0, 0]);
    }
    let remaining = footer.strip_prefix(prefix.as_slice()).ok_or(ArchiveError)?;
    check_footer_fields(remaining)
}

fn check_footer_fields(mut remaining: &[u8]) -> Result<(), ArchiveError> {
    // The writer uses increasing, delta-encoded top-level field IDs. Checking
    // the whole footer rules out a second or out-of-order schema declaration.
    let mut field = 2;
    loop {
        let (&header, value) = remaining.split_first().ok_or(ArchiveError)?;
        if header == 0 && value.is_empty() {
            return Ok(());
        }
        field = next_field(field, header)?;
        let kind = header & 0x0f;
        // FileMetaData has a row count, row groups, optional key-value metadata,
        // created_by and column orders after the schema.
        if !matches!((field, kind), (3, 6) | (4 | 5 | 7, 9) | (6, 8)) {
            return Err(ArchiveError);
        }
        remaining = skip_value(value, kind, MAX_NESTING)?;
    }
}

fn next_field(previous: i16, header: u8) -> Result<i16, ArchiveError> {
    let delta = header >> 4;
    if delta == 0 {
        return Err(ArchiveError);
    }
    previous.checked_add(i16::from(delta)).ok_or(ArchiveError)
}

fn read_unsigned(mut input: &[u8]) -> Result<(u64, &[u8]), ArchiveError> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = input.split_first().ok_or(ArchiveError)?;
        if shift == 63 && byte > 1 {
            return Err(ArchiveError);
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok((value, rest));
        }
        input = rest;
    }
    Err(ArchiveError)
}

fn skip_value(input: &[u8], kind: u8, depth: u8) -> Result<&[u8], ArchiveError> {
    // Only the compact value types present in the v1 footer are needed here.
    // The nesting limit and footer length bound the work before native parsing.
    if depth == 0 {
        return Err(ArchiveError);
    }
    match kind {
        1 | 2 => Ok(input), // A boolean struct field carries its value in the header.
        3 => input.get(1..).ok_or(ArchiveError),
        4..=6 => Ok(read_unsigned(input)?.1),
        7 => input.get(8..).ok_or(ArchiveError),
        8 => {
            let (len, rest) = read_unsigned(input)?;
            rest.get(usize::try_from(len).map_err(|_| ArchiveError)?..)
                .ok_or(ArchiveError)
        }
        9 => skip_list(input, depth - 1),
        12 => skip_struct(input, depth - 1),
        _ => Err(ArchiveError),
    }
}

fn skip_list(input: &[u8], depth: u8) -> Result<&[u8], ArchiveError> {
    let (&header, rest) = input.split_first().ok_or(ArchiveError)?;
    let (len, mut remaining) = match header >> 4 {
        15 => read_unsigned(rest)?,
        len => (u64::from(len), rest),
    };
    let len = usize::try_from(len).map_err(|_| ArchiveError)?;
    // Each list item takes at least one byte, including boolean items.
    if len > remaining.len() {
        return Err(ArchiveError);
    }
    let kind = match header & 0x0f {
        1 => 3,
        2 => return Err(ArchiveError),
        kind => kind,
    };
    for _ in 0..len {
        remaining = skip_value(remaining, kind, depth)?;
    }
    Ok(remaining)
}

fn skip_struct(mut remaining: &[u8], depth: u8) -> Result<&[u8], ArchiveError> {
    let mut field = 0;
    loop {
        let (&header, value) = remaining.split_first().ok_or(ArchiveError)?;
        if header == 0 {
            return Ok(value);
        }
        field = next_field(field, header)?;
        remaining = skip_value(value, header & 0x0f, depth)?;
    }
}
