//! Exact tenant-owned property-history segments and immutable object I/O.
//!
//! [`encode`] writes the v1 Parquet profile from resolved historical evidence.
//! [`decode`] checks the stored flat schema and bounded pages, then reconstructs
//! and verifies the original tenant-owned evidence.
//!
//! Run `cargo run -p fleetiq-archive --example codec` to read a historical v1
//! segment and round-trip its evidence.
mod profile;
mod wire;
use fleetiq_domain::TenantId;
use fleetiq_history::StoredPropertyChange;
use parquet::{
    basic::{Compression, Encoding},
    data_type::{ByteArray, ByteArrayType},
    file::{
        metadata::{KeyValue, ParquetMetaDataOptions, ParquetMetaDataReader},
        properties::{EnabledStatistics, WriterProperties, WriterVersion},
        writer::SerializedFileWriter,
    },
    schema::{
        parser::parse_message_type,
        types::{SchemaDescriptor, TypePtr},
    },
};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::{fmt::Write as _, io::Write};
/// Maximum interpretations per independently bounded segment.
pub const MAX_ROWS: usize = 256;
/// Maximum UTF-8 bytes per exact field; oversized evidence is never truncated.
pub const MAX_FIELD_BYTES: usize = 8192;
/// Maximum aggregate logical field bytes.
pub const MAX_LOGICAL_BYTES: usize = 1_048_576;
/// Maximum accepted or emitted Parquet file bytes.
pub const MAX_FILE_BYTES: usize = 2_097_152;
const MAX_FOOTER: usize = 32_768;
const FORMAT: &str = "property-history-v1";
/// Invalid, unsupported or oversized segment; diagnostics contain no evidence.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct ArchiveError;
impl std::fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid or unsupported archive segment")
    }
}
impl std::error::Error for ArchiveError {}
impl From<parquet::errors::ParquetError> for ArchiveError {
    fn from(_: parquet::errors::ParquetError) -> Self {
        Self
    }
}
#[derive(Clone, Copy)]
enum CodecError {
    Limit,
    Evidence,
    Writer,
}

fn writer_failure(_: parquet::errors::ParquetError) -> CodecError {
    CodecError::Writer
}

impl From<CodecError> for ArchiveError {
    fn from(_: CodecError) -> Self {
        Self
    }
}

fn schema() -> Result<TypePtr, CodecError> {
    let mut fields = String::new();
    for name in wire::NAMES {
        write!(fields, "required binary {name} (UTF8); ").map_err(|_| CodecError::Writer)?;
    }
    let name = profile::SCHEMA_NAME;
    parse_message_type(&format!("message {name} {{ {fields} }}"))
        .map(Arc::new)
        .map_err(writer_failure)
}
fn validate(
    tenant: &TenantId,
    rows: &[StoredPropertyChange],
) -> Result<Vec<wire::Fields>, CodecError> {
    if rows.is_empty() || rows.len() > MAX_ROWS {
        return Err(CodecError::Limit);
    }
    let mut fields = Vec::with_capacity(rows.len());
    let mut total = 0;
    for (index, row) in rows.iter().enumerate() {
        if row.tenant_id() != tenant || rows.iter().take(index).any(|r| r.id() == row.id()) {
            return Err(CodecError::Evidence);
        }
        let f = wire::fields(row)?;
        for value in &f {
            if value.len() > MAX_FIELD_BYTES {
                return Err(CodecError::Limit);
            }
            total += value.len();
        }
        if total > MAX_LOGICAL_BYTES {
            return Err(CodecError::Limit);
        }
        fields.push(f);
    }
    Ok(fields)
}
fn digest(fields: &[wire::Fields]) -> Option<String> {
    let mut hash = Sha256::new();
    hash.update(FORMAT.as_bytes());
    for row in fields {
        for field in row {
            hash.update(u64::try_from(field.len()).ok()?.to_be_bytes());
            hash.update(field.as_bytes());
        }
    }
    hex_lower(&hash.finalize()).ok()
}

fn hex_lower(bytes: &[u8]) -> Result<String, std::fmt::Error> {
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(result, "{byte:02x}")?;
    }
    Ok(result)
}
/// Encodes exact evidence into one uncompressed, flat Parquet row group.
/// # Errors
/// Rejects invalid scope, duplicate identities, size limits or writer failures.
pub fn encode(tenant: &TenantId, rows: &[StoredPropertyChange]) -> Result<Vec<u8>, ArchiveError> {
    encode_checked(Vec::new(), tenant, rows).map_err(Into::into)
}

fn encode_checked<W: Write + Send>(
    mut output: W,
    tenant: &TenantId,
    rows: &[StoredPropertyChange],
) -> Result<W, CodecError> {
    let fields = validate(tenant, rows)?;
    let props = WriterProperties::builder()
        .set_writer_version(WriterVersion::PARQUET_1_0)
        .set_dictionary_enabled(false)
        .set_encoding(Encoding::PLAIN)
        .set_compression(Compression::UNCOMPRESSED)
        .set_statistics_enabled(EnabledStatistics::None)
        .set_offset_index_disabled(true)
        .set_created_by("fleetiq-archive-v1".into())
        .set_write_batch_size(MAX_ROWS)
        .set_data_page_size_limit(MAX_FILE_BYTES)
        .set_key_value_metadata(Some(vec![
            KeyValue::new("fleetiq.archive.format".into(), Some(FORMAT.into())),
            KeyValue::new(
                "fleetiq.archive.sha256".into(),
                Some(digest(&fields).ok_or(CodecError::Writer)?),
            ),
        ]))
        .build();
    let mut writer = SerializedFileWriter::new(&mut output, schema()?, Arc::new(props))
        .map_err(writer_failure)?;
    let mut group = writer.next_row_group().map_err(writer_failure)?;
    for i in 0..wire::NAMES.len() {
        let values = fields
            .iter()
            .map(|f| {
                f.get(i)
                    .map(|field| ByteArray::from(field.as_str()))
                    .ok_or(CodecError::Writer)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut column = group
            .next_column()
            .map_err(writer_failure)?
            .ok_or(CodecError::Writer)?;
        column
            .typed::<ByteArrayType>()
            .write_batch(&values, None, None)
            .map_err(writer_failure)?;
        column.close().map_err(writer_failure)?;
    }
    group.close().map_err(writer_failure)?;
    writer.finish().map_err(writer_failure)?;
    if writer.bytes_written() > MAX_FILE_BYTES {
        return Err(CodecError::Limit);
    }
    drop(writer);
    Ok(output)
}
/// Decodes a version-one segment and revalidates domain evidence.
///
/// The footer must declare the writer's canonical compact Thrift schema with
/// one flat root and the ordered, required UTF-8 columns of v1.
///
/// # Errors
/// Rejects malformed metadata/pages, unsupported profiles, scope mismatch or limits.
pub fn decode(tenant: &TenantId, bytes: &[u8]) -> Result<Vec<StoredPropertyChange>, ArchiveError> {
    decode_checked(tenant, bytes).map_err(Into::into)
}

fn decode_checked(
    tenant: &TenantId,
    bytes: &[u8],
) -> Result<Vec<StoredPropertyChange>, CodecError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(CodecError::Limit);
    }
    let Some((body, trailer)) = bytes
        .strip_suffix(b"PAR1")
        .and_then(<[u8]>::split_last_chunk)
    else {
        return Err(CodecError::Evidence);
    };
    if !body.starts_with(b"PAR1") {
        return Err(CodecError::Evidence);
    }
    let footer = u32::from_le_bytes(*trailer);
    let footer = usize::try_from(footer).map_err(|_| CodecError::Evidence)?;
    if footer > body.len() - 4 {
        return Err(CodecError::Evidence);
    }
    if footer > MAX_FOOTER {
        return Err(CodecError::Limit);
    }
    let footer_start = body.len() - footer;
    let stored_footer = body.get(footer_start..).ok_or(CodecError::Evidence)?;
    // Validate the on-disk schema and column identities before supplying our schema to Parquet.
    profile::check_footer(stored_footer)?;
    let options =
        ParquetMetaDataOptions::new().with_schema(Arc::new(SchemaDescriptor::new(schema()?)));
    let metadata =
        ParquetMetaDataReader::decode_metadata_with_options(stored_footer, Some(&options))
            .map_err(|_| CodecError::Evidence)?;
    let file = metadata.file_metadata();
    let [group] = metadata.row_groups() else {
        return Err(CodecError::Evidence);
    };
    let Some([format, checksum]) = file.key_value_metadata().map(Vec::as_slice) else {
        return Err(CodecError::Evidence);
    };
    if format.key != "fleetiq.archive.format"
        || format.value.as_deref() != Some(FORMAT)
        || checksum.key != "fleetiq.archive.sha256"
    {
        return Err(CodecError::Evidence);
    }
    // The single uncompressed row group occupies the file between the leading magic and footer.
    if group.num_rows() != file.num_rows()
        || group.num_columns() != wire::NAMES.len()
        || usize::try_from(group.total_byte_size()).map_err(|_| CodecError::Evidence)?
            != footer_start - 4
    {
        return Err(CodecError::Evidence);
    }
    let rows = u64::try_from(file.num_rows()).map_err(|_| CodecError::Evidence)?;
    if rows == 0 || rows > MAX_ROWS as u64 {
        return Err(CodecError::Limit);
    }
    let rows = usize::try_from(rows).map_err(|_| CodecError::Evidence)?;
    let mut columns = Vec::new();
    let mut offset = 4;
    let mut logical = 0;
    for column in group.columns() {
        if column.compression() != Compression::UNCOMPRESSED
            || column.dictionary_page_offset().is_some()
            || column.file_path().is_some()
            || column.num_values() != file.num_rows()
        {
            return Err(CodecError::Evidence);
        }
        let start = usize::try_from(column.data_page_offset()).map_err(|_| CodecError::Evidence)?;
        let size = usize::try_from(column.compressed_size()).map_err(|_| CodecError::Evidence)?;
        let end = start.checked_add(size).ok_or(CodecError::Evidence)?;
        if start != offset
            || end > footer_start
            || column.uncompressed_size() != column.compressed_size()
        {
            return Err(CodecError::Evidence);
        }
        let values = profile::column(bytes.get(start..end).ok_or(CodecError::Evidence)?, rows)?;
        logical += values.iter().map(String::len).sum::<usize>();
        if logical > MAX_LOGICAL_BYTES {
            return Err(CodecError::Limit);
        }
        columns.push(values);
        offset = end;
    }
    if offset != footer_start {
        return Err(CodecError::Evidence);
    }
    let mut result = Vec::with_capacity(rows);
    for row in 0..rows {
        let mut fields = wire::Fields::default();
        for (field, column) in fields.iter_mut().zip(&columns) {
            field.clone_from(column.get(row).ok_or(CodecError::Evidence)?);
        }
        result.push(wire::reconstruct(&fields)?);
    }
    let checked = validate(tenant, &result)?;
    let digest = digest(&checked).ok_or(CodecError::Evidence)?;
    if checksum.value.as_deref() != Some(digest.as_str()) {
        return Err(CodecError::Evidence);
    }
    Ok(result)
}

/// Immutable operator-configured archive object storage.
pub mod objects;
mod publication;
mod restoration;

mod numeric_summary;
pub use numeric_summary::NumericArchiveDecoder;

mod export_codec;
pub use export_codec::ExactExportCodec;
