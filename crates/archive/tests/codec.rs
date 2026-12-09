//! Exact evidence and hostile segment regression fixtures.
#![cfg(test)]

use bytes::Bytes;
use fleetiq_archive::{
    ArchiveError, ExactExportCodec, MAX_FIELD_BYTES, MAX_FILE_BYTES, decode, encode,
};
use fleetiq_domain::{PropertyValue, TenantId};
use fleetiq_history::{
    StoredPropertyChange,
    exports::{ExportCodec, ExportFailure},
};
use parquet::{
    basic::{Compression, ConvertedType, Encoding, Type},
    data_type::{ByteArray, ByteArrayType},
    file::{
        properties::{EnabledStatistics, WriterProperties, WriterPropertiesBuilder, WriterVersion},
        reader::FileReader,
        serialized_reader::SerializedFileReader,
        writer::SerializedFileWriter,
    },
    record::RowAccessor,
    schema::parser::parse_message_type,
};
use std::sync::Arc;

#[path = "support/evidence.rs"]
mod evidence;
use evidence::evidence;

const V1_COLUMNS: [&str; 23] = [
    "tenant",
    "message",
    "package",
    "package_version",
    "output",
    "binding",
    "revision",
    "basis",
    "event",
    "effective",
    "known",
    "target",
    "property",
    "property_version",
    "device",
    "endpoint",
    "signal",
    "device_at",
    "received",
    "value_kind",
    "value",
    "unit",
    "quality",
];

fn rewrite_parquet(
    valid: &[u8],
    declarations: &[String],
    configure: impl FnOnce(WriterPropertiesBuilder) -> WriterPropertiesBuilder,
) -> Vec<u8> {
    let input = SerializedFileReader::new(Bytes::copy_from_slice(valid)).unwrap();
    let rows = input
        .get_row_iter(None)
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let schema = parse_message_type(&format!(
        "message fleetiq_history_v1 {{ {} }}",
        declarations.join(" ")
    ))
    .unwrap();
    let props = configure(
        WriterProperties::builder()
            .set_writer_version(WriterVersion::PARQUET_1_0)
            .set_dictionary_enabled(false)
            .set_encoding(Encoding::PLAIN)
            .set_compression(Compression::UNCOMPRESSED)
            .set_statistics_enabled(EnabledStatistics::None)
            .set_offset_index_disabled(true)
            .set_key_value_metadata(
                input
                    .metadata()
                    .file_metadata()
                    .key_value_metadata()
                    .cloned(),
            ),
    )
    .build();
    let mut writer =
        SerializedFileWriter::new(Vec::new(), Arc::new(schema), Arc::new(props)).unwrap();
    let mut group = writer.next_row_group().unwrap();
    for i in 0..V1_COLUMNS.len() {
        let values = rows
            .iter()
            .map(|row| ByteArray::from(row.get_string(i).unwrap().as_str()))
            .collect::<Vec<_>>();
        let mut column = group.next_column().unwrap().unwrap();
        column
            .typed::<ByteArrayType>()
            .write_batch(&values, None, None)
            .unwrap();
        column.close().unwrap();
    }
    group.close().unwrap();
    writer.into_inner().unwrap()
}

#[test]
fn rejects_parquet_that_declares_other_columns() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let bytes = encode(&tenant, &[evidence(0, PropertyValue::Integer(42))]).unwrap();
    let declarations = V1_COLUMNS.map(|name| format!("required binary {name} (UTF8);"));
    let mut renamed = declarations.clone();
    renamed[0] = "required binary organization (UTF8);".into();
    let mut reordered = declarations.clone();
    reordered.swap(0, 1);
    let mut raw_binary = declarations.clone();
    raw_binary[0] = "required binary tenant;".into();
    let mut nested = declarations.clone();
    nested[0] = "required group organization { required binary tenant (UTF8); }".into();
    for (schema_change, declarations) in [
        ("renamed", renamed),
        ("reordered", reordered),
        ("raw binary", raw_binary),
        ("nested", nested),
    ] {
        let different = rewrite_parquet(&bytes, &declarations, std::convert::identity);
        assert_eq!(
            decode(&tenant, &different),
            Err(ArchiveError),
            "{schema_change}"
        );
    }
}

#[test]
fn archive_profile_rejects_parquet_with_chunk_statistics() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let bytes = encode(&tenant, &[evidence(0, PropertyValue::Integer(42))]).unwrap();
    let declarations = V1_COLUMNS.map(|name| format!("required binary {name} (UTF8);"));
    let with_statistics = rewrite_parquet(&bytes, &declarations, |props| {
        props.set_statistics_enabled(EnabledStatistics::Chunk)
    });
    let reader = SerializedFileReader::new(Bytes::copy_from_slice(&with_statistics)).unwrap();
    assert_eq!(reader.metadata().file_metadata().num_rows(), 1);
    assert_eq!(
        ExactExportCodec.decode(&tenant, &with_statistics),
        Err(ExportFailure::Coverage)
    );
}

#[test]
fn export_decoding_reports_a_footer_size_limit() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let bytes = encode(&tenant, &[evidence(0, PropertyValue::Integer(42))]).unwrap();
    let declarations = V1_COLUMNS.map(|name| format!("required binary {name} (UTF8);"));
    let long_footer = rewrite_parquet(&bytes, &declarations, |props| {
        props.set_created_by("x".repeat(32_768))
    });
    assert!(long_footer.len() < MAX_FILE_BYTES);
    assert_eq!(decode(&tenant, &long_footer), Err(ArchiveError));
    assert_eq!(
        ExactExportCodec.decode(&tenant, &long_footer),
        Err(ExportFailure::Limit)
    );
}

fn exact_evidence() -> [StoredPropertyChange; 4] {
    [
        evidence(0, PropertyValue::Integer(i64::MIN)),
        evidence(
            1,
            PropertyValue::Decimal(
                "123456789012345678901234567890.000000000000000001"
                    .parse()
                    .unwrap(),
            ),
        ),
        evidence(2, PropertyValue::Boolean(true)),
        evidence(3, PropertyValue::Text("\0\n日本語".into())),
    ]
}

#[test]
fn historical_v1_segments_preserve_exact_evidence_and_writer_bytes() {
    // Equivalent synthetic evidence emitted by the original released writer and
    // the immediate pre-fix writer using each checkout's locked dependencies.
    let original = include_bytes!("fixtures/property-history-v1-parquet-60.1.parquet"); // 2c42ff5
    let pre_fix = include_bytes!("fixtures/property-history-v1-parquet-60.2.parquet"); // da4d395
    let tenant = TenantId::new("tenant-a").unwrap();
    let rows = exact_evidence();
    for bytes in [original.as_slice(), pre_fix.as_slice()] {
        assert_eq!(decode(&tenant, bytes).unwrap(), rows);
        let native = SerializedFileReader::new(Bytes::copy_from_slice(bytes)).unwrap();
        let columns = native.metadata().file_metadata().schema_descr().columns();
        assert_eq!(
            columns
                .iter()
                .map(|column| column.name())
                .collect::<Vec<_>>(),
            V1_COLUMNS
        );
        assert!(columns.iter().all(|column| {
            column.max_def_level() == 0
                && column.max_rep_level() == 0
                && column.path().parts().len() == 1
                && column.physical_type() == Type::BYTE_ARRAY
                && column.converted_type() == ConvertedType::UTF8
        }));
        let first = native.get_row_iter(None).unwrap().next().unwrap().unwrap();
        assert_eq!(first.get_string(0).unwrap(), "tenant-a");
        assert_eq!(first.get_string(20).unwrap(), &i64::MIN.to_string());
    }
    assert_eq!(encode(&tenant, &rows).unwrap(), pre_fix);
}

#[test]
fn exact_evidence_round_trips_and_rejects_bad_segments() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let rows = exact_evidence();
    let bytes = encode(&tenant, &rows).unwrap();
    for position in (0..bytes.len()).step_by(31) {
        let mut mutated = bytes.clone();
        mutated[position] ^= 128;
        if let Ok(decoded) = decode(&tenant, &mutated) {
            assert_eq!(decoded, rows);
        }
    }
    assert_eq!(decode(&tenant, &bytes).unwrap(), rows);
    assert!(decode(&TenantId::new("tenant-b").unwrap(), &bytes).is_err());
    assert!(decode(&tenant, &bytes[..bytes.len() - 1]).is_err());
    assert!(encode(&tenant, &[rows[0].clone(), rows[0].clone()]).is_err());
    assert!(encode(&TenantId::new("tenant-b").unwrap(), &rows).is_err());
}
#[test]
fn export_encoding_distinguishes_invalid_evidence_from_size_limits() {
    let codec = ExactExportCodec;
    let tenant = TenantId::new("tenant-a").unwrap();
    let other = TenantId::new("tenant-b").unwrap();
    let row = evidence(0, PropertyValue::Integer(42));
    assert_eq!(
        codec.encode(&other, std::slice::from_ref(&row)),
        Err(ExportFailure::Coverage)
    );
    assert_eq!(
        codec.encode(&tenant, &[row.clone(), row]),
        Err(ExportFailure::Coverage)
    );
    let too_large = evidence(0, PropertyValue::Text("x".repeat(MAX_FIELD_BYTES + 1)));
    assert_eq!(
        codec.encode(&tenant, &[too_large]),
        Err(ExportFailure::Limit)
    );
}

#[test]
fn profile_limits_and_integrity_fail_closed() {
    use fleetiq_archive::MAX_ROWS;
    let tenant = TenantId::new("tenant-a").unwrap();
    assert!(encode(&tenant, &[]).is_err());
    let rows = (0..=MAX_ROWS)
        .map(|i| evidence(u32::try_from(i).unwrap(), PropertyValue::Integer(1)))
        .collect::<Vec<_>>();
    assert!(encode(&tenant, &rows).is_err());
    assert!(
        encode(
            &tenant,
            &[evidence(
                0,
                PropertyValue::Text("x".repeat(MAX_FIELD_BYTES + 1))
            )]
        )
        .is_err()
    );
    let maximum = evidence(0, PropertyValue::Text("x".repeat(MAX_FIELD_BYTES)));
    assert_eq!(
        decode(
            &tenant,
            &encode(&tenant, std::slice::from_ref(&maximum)).unwrap()
        )
        .unwrap(),
        vec![maximum]
    );
    assert!(decode(&tenant, &vec![0; MAX_FILE_BYTES + 1]).is_err());
    assert!(
        encode(
            &tenant,
            &[evidence(
                0,
                PropertyValue::Decimal("1e1000000000".parse().unwrap())
            )]
        )
        .is_err()
    );
    let rows = (0..MAX_ROWS)
        .map(|i| {
            evidence(
                u32::try_from(i).unwrap(),
                PropertyValue::Text("x".repeat(MAX_FIELD_BYTES)),
            )
        })
        .collect::<Vec<_>>();
    assert!(encode(&tenant, &rows).is_err());
    let bytes = encode(
        &tenant,
        &[evidence(
            0,
            PropertyValue::Text("archive-test-sentinel".into()),
        )],
    )
    .unwrap();
    for cut in 0..bytes.len() {
        assert!(decode(&tenant, &bytes[..cut]).is_err());
    }
    let mut unsupported = bytes.clone();
    let position = unsupported
        .windows(19)
        .position(|b| b == b"property-history-v1")
        .unwrap();
    unsupported[position + 18] = b'2';
    assert!(decode(&tenant, &unsupported).is_err());
    let mut damaged = bytes.clone();
    let position = damaged
        .windows(21)
        .position(|b| b == b"archive-test-sentinel")
        .unwrap();
    damaged[position] = b'X';
    assert!(decode(&tenant, &damaged).is_err());
    let mut footer = bytes.clone();
    let end = footer.len();
    footer[end - 8..end - 4].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(decode(&tenant, &footer).is_err());
    // Native page decoder is never reached for V2, dictionary or oversized headers.
    for prefix in [1, 2, 4, 255] {
        let mut page = bytes.clone();
        page[5] = prefix;
        assert!(decode(&tenant, &page).is_err());
    }
}
#[test]
fn representative_segment() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let rows = (0..fleetiq_archive::MAX_ROWS)
        .map(|i| {
            evidence(
                u32::try_from(i).unwrap(),
                PropertyValue::Text("synthetic-reading-".repeat(170)),
            )
        })
        .collect::<Vec<_>>();
    let bytes = encode(&tenant, &rows).unwrap();
    assert_eq!(decode(&tenant, &bytes).unwrap(), rows);
    println!(
        "archive_profile=v1 rows={} encoded_bytes={} file_cap={}",
        rows.len(),
        bytes.len(),
        fleetiq_archive::MAX_FILE_BYTES
    );
}
