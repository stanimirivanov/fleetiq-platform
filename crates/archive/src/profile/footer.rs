//! Compact Thrift footer preflight for the exact v1 writer profile.
use super::varint;
use crate::{CodecError, CodecError::Evidence, wire};

pub(crate) const SCHEMA_NAME: &str = "fleetiq_history_v1";
const STRUCT_KIND: u8 = 12;

#[derive(Clone, Copy)]
enum Value {
    I16,
    I32,
    I64,
    Binary,
    List(&'static Value),
    Struct(&'static [Field]),
    ColumnChunks,
}

impl Value {
    fn kind(self) -> u8 {
        match self {
            Self::I16 => 4,
            Self::I32 => 5,
            Self::I64 => 6,
            Self::Binary => 8,
            Self::List(_) | Self::ColumnChunks => 9,
            Self::Struct(_) => STRUCT_KIND,
        }
    }
}

type Field = (u8, Value);

use Value::{Binary, ColumnChunks, I16, I32, I64, List, Struct};

// Metadata fields emitted by the v1 writer after the schema. Parquet reads
// known fields by ID, so every field and list element must carry the type it
// expects before both readers can advance over the same bytes.
const FILE_FIELDS: &[Field] = &[
    (3, I64),                                        // num_rows
    (4, List(&Struct(ROW_GROUP_FIELDS))),            // row_groups
    (5, List(&Struct(&[(1, Binary), (2, Binary)]))), // key_value_metadata
    (6, Binary),                                     // created_by
    (7, List(&Struct(&[(1, Struct(&[]))]))),         // column_orders (TYPE_ORDER)
];
const ROW_GROUP_FIELDS: &[Field] = &[
    (1, ColumnChunks), // columns
    (2, I64),          // total_byte_size
    (3, I64),          // num_rows
    (5, I64),          // file_offset
    (6, I64),          // total_compressed_size
    (7, I16),          // ordinal
];
const COLUMN_METADATA_FIELDS: &[Field] = &[
    (4, I32),                                             // codec
    (5, I64),                                             // num_values
    (6, I64),                                             // total_uncompressed_size
    (7, I64),                                             // total_compressed_size
    (9, I64),                                             // data_page_offset
    (13, List(&Struct(&[(1, I32), (2, I32), (3, I32)]))), // encoding_stats
];

pub(crate) fn check_footer(footer: &[u8]) -> Result<(), CodecError> {
    // The compact Thrift v1 writer emits FileMetaData.version (i32 = 1), then
    // FileMetaData.schema (a long list of structs). Its root has only a name and
    // a child count. These bytes are identical in both released v1 writers.
    let count = u32::try_from(wire::NAMES.len()).map_err(|_| Evidence)?;
    let mut prefix = vec![0x15, 2, 0x19, 0xfc];
    varint(count + 1, &mut prefix);
    prefix.push(0x48); // SchemaElement.name (field 4, binary)
    varint(
        u32::try_from(SCHEMA_NAME.len()).map_err(|_| Evidence)?,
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
            u32::try_from(name.len()).map_err(|_| Evidence)?,
            &mut prefix,
        );
        prefix.extend(name.as_bytes());
        // Converted type UTF8 (0), then end of the leaf SchemaElement.
        prefix.extend([0x25, 0, 0]);
    }
    let remaining = footer.strip_prefix(prefix.as_slice()).ok_or(Evidence)?;
    // Delta-encoded field IDs increase from the validated schema (field 2),
    // so the remainder cannot redeclare or reorder it.
    if !skip_fields(remaining, 2, FILE_FIELDS)?.is_empty() {
        return Err(Evidence);
    }
    Ok(())
}

fn skip_fields<'a>(
    mut remaining: &'a [u8],
    mut field: u8,
    expected: &[Field],
) -> Result<&'a [u8], CodecError> {
    loop {
        let (&header, value) = remaining.split_first().ok_or(Evidence)?;
        if header == 0 {
            return Ok(value);
        }
        let delta = header >> 4;
        if delta == 0 {
            return Err(Evidence);
        }
        field = field.checked_add(delta).ok_or(Evidence)?;
        let &(_, value_type) = expected
            .iter()
            .find(|&&(id, _)| id == field)
            .ok_or(Evidence)?;
        if header & 0x0f != value_type.kind() {
            return Err(Evidence);
        }
        remaining = skip_value(value, value_type)?;
    }
}

fn read_unsigned(mut input: &[u8]) -> Result<(u64, &[u8]), CodecError> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = input.split_first().ok_or(Evidence)?;
        if shift == 63 && byte > 1 {
            return Err(Evidence);
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok((value, rest));
        }
        input = rest;
    }
    Err(Evidence)
}

fn skip_value(input: &[u8], value_type: Value) -> Result<&[u8], CodecError> {
    match value_type {
        I16 | I32 | I64 => {
            let (value, rest) = read_unsigned(input)?;
            match value_type {
                I16 if value > u64::from(u16::MAX) => Err(Evidence),
                I32 if value > u64::from(u32::MAX) => Err(Evidence),
                _ => Ok(rest),
            }
        }
        Binary => {
            let (len, rest) = read_unsigned(input)?;
            rest.get(usize::try_from(len).map_err(|_| Evidence)?..)
                .ok_or(Evidence)
        }
        List(element) => skip_list(input, *element),
        Struct(fields) => skip_fields(input, 0, fields),
        ColumnChunks => check_column_chunks(input),
    }
}

fn read_list(input: &[u8], element_kind: u8) -> Result<(usize, &[u8]), CodecError> {
    let (&header, rest) = input.split_first().ok_or(Evidence)?;
    if header & 0x0f != element_kind {
        return Err(Evidence);
    }
    let (len, remaining) = match header >> 4 {
        15 => read_unsigned(rest)?,
        len => (u64::from(len), rest),
    };
    let len = usize::try_from(len).map_err(|_| Evidence)?;
    // The grammar fixes the nesting depth and each permitted list item takes
    // at least one byte in the bounded footer.
    if len > remaining.len() {
        return Err(Evidence);
    }
    Ok((len, remaining))
}

fn skip_list(input: &[u8], element: Value) -> Result<&[u8], CodecError> {
    let (len, mut remaining) = read_list(input, element.kind())?;
    for _ in 0..len {
        remaining = skip_value(remaining, element)?;
    }
    Ok(remaining)
}

fn check_column_chunks(input: &[u8]) -> Result<&[u8], CodecError> {
    let (len, mut remaining) = read_list(input, STRUCT_KIND)?;
    if len != wire::NAMES.len() {
        return Err(Evidence);
    }
    for name in wire::NAMES {
        // ColumnChunk.file_offset (field 2, i64) precedes its metadata struct.
        let chunk = remaining.strip_prefix(&[0x26]).ok_or(Evidence)?;
        let (_, chunk) = read_unsigned(chunk)?;
        // Parquet uses the supplied schema descriptor for these redundant fields.
        // Require the on-disk BYTE_ARRAY type (6), then the list of encodings.
        let metadata = chunk
            .strip_prefix(&[0x1c, 0x15, 12, 0x19])
            .ok_or(Evidence)?;
        let metadata = skip_list(metadata, I32)?;
        // ColumnMetaData.path_in_schema (field 3) is a list of one binary name.
        let metadata = metadata.strip_prefix(&[0x19, 0x18]).ok_or(Evidence)?;
        let (name_len, metadata) = read_unsigned(metadata)?;
        if usize::try_from(name_len).map_err(|_| Evidence)? != name.len() {
            return Err(Evidence);
        }
        let metadata = metadata.strip_prefix(name.as_bytes()).ok_or(Evidence)?;
        let chunk = skip_fields(metadata, 3, COLUMN_METADATA_FIELDS)?;
        remaining = chunk.strip_prefix(&[0]).ok_or(Evidence)?;
    }
    Ok(remaining)
}
