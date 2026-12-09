use super::*;
use fleetiq_domain::PropertyValue;
use fleetiq_history::exports::{
    ExportClaim, ExportLease, ExportRepository, ExportTick, ExportTicket, export_once,
};
use std::{
    future::{Future, ready},
    io::{self, Write},
    sync::Mutex,
};

#[path = "../../tests/support/evidence.rs"]
mod evidence;

const SELECTION: &[u8] =
    include_bytes!("../../tests/fixtures/property-history-v1-parquet-60.2.parquet");
const LEGACY_SELECTION: &[u8] =
    include_bytes!("../../tests/fixtures/property-history-v1-parquet-60.1.parquet");

struct FrozenSelection {
    payload: Vec<u8>,
    completion: Result<bool, ExportFailure>,
    acknowledgement: Result<(), ExportFailure>,
    calls: Mutex<Vec<&'static str>>,
}

impl FrozenSelection {
    fn new(payload: Vec<u8>) -> Self {
        Self {
            payload,
            completion: Ok(true),
            acknowledgement: Ok(()),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn assert_calls(&self, expected: &[&str]) {
        assert_eq!(*self.calls.lock().unwrap(), expected);
    }
}

impl ExportRepository for FrozenSelection {
    fn claim(
        &self,
        tenant: &TenantId,
        ticket: ExportTicket,
    ) -> impl Future<Output = Result<ExportClaim, ExportFailure>> + Send {
        self.calls.lock().unwrap().push("claim");
        ready(Ok(ExportClaim::Claimed(ExportLease {
            tenant: tenant.clone(),
            ticket,
            attempt: 1,
            payload: self.payload.clone(),
        })))
    }

    fn complete(
        &self,
        _: &ExportLease,
        bytes: &[u8],
    ) -> impl Future<Output = Result<bool, ExportFailure>> + Send {
        assert_eq!(bytes, self.payload);
        self.calls.lock().unwrap().push("complete");
        ready(self.completion)
    }

    fn abandon(&self, _: &ExportLease) -> impl Future<Output = Result<(), ExportFailure>> + Send {
        self.calls.lock().unwrap().push("abandon");
        ready(self.acknowledgement)
    }
}

#[tokio::test]
async fn worker_publishes_both_writer_versions_without_abandoning_committed_attempts() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let ticket = ExportTicket::new(1).unwrap();
    for selection in [LEGACY_SELECTION, SELECTION] {
        let repo = FrozenSelection {
            acknowledgement: Err(ExportFailure::Storage),
            ..FrozenSelection::new(selection.to_vec())
        };
        assert_eq!(
            export_once(&repo, &ExactExportCodec, &tenant, ticket).await,
            Ok(ExportTick::Ready)
        );
        repo.assert_calls(&["claim", "complete"]);
    }
}

#[tokio::test]
async fn worker_acknowledges_stop_after_fencing_or_publication_failure() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let ticket = ExportTicket::new(1).unwrap();
    for (completion, acknowledgement, expected) in [
        (Ok(false), Ok(()), Ok(ExportTick::Fenced)),
        (
            Err(ExportFailure::Storage),
            Ok(()),
            Err(ExportFailure::Storage),
        ),
        (
            Ok(false),
            Err(ExportFailure::Storage),
            Err(ExportFailure::Storage),
        ),
    ] {
        let repo = FrozenSelection {
            completion,
            acknowledgement,
            ..FrozenSelection::new(SELECTION.to_vec())
        };
        assert_eq!(
            export_once(&repo, &ExactExportCodec, &tenant, ticket).await,
            expected
        );
        repo.assert_calls(&["claim", "complete", "abandon"]);
    }
}

struct UnavailableWriter;

impl Write for UnavailableWriter {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("writer failure test fixture"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn selection_encoding_reports_writer_failure_as_storage() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let rows = ExactExportCodec.decode(&tenant, SELECTION).unwrap();
    assert!(matches!(
        encode_into(UnavailableWriter, &tenant, &rows),
        Err(ExportFailure::Storage)
    ));
}

#[tokio::test]
async fn worker_reports_invalid_coverage_and_abandons_attempt() {
    let repo = FrozenSelection::new(SELECTION.to_vec());
    assert_eq!(
        export_once(
            &repo,
            &ExactExportCodec,
            &TenantId::new("tenant-b").unwrap(),
            ExportTicket::new(1).unwrap(),
        )
        .await,
        Err(ExportFailure::Coverage)
    );
    repo.assert_calls(&["claim", "abandon"]);
}

#[tokio::test]
async fn worker_rejects_empty_or_truncated_files_and_digest_mismatches() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let ticket = ExportTicket::new(1).unwrap();
    let mut changed = SELECTION.to_vec();
    let decimal = b"123456789012345678901234567890.000000000000000001";
    let offset = changed
        .windows(decimal.len())
        .position(|window| window == decimal)
        .unwrap();
    changed[offset] = b'2';
    for payload in [vec![], SELECTION[..SELECTION.len() - 1].to_vec(), changed] {
        let repo = FrozenSelection::new(payload);
        assert_eq!(
            export_once(&repo, &ExactExportCodec, &tenant, ticket).await,
            Err(ExportFailure::Coverage)
        );
        repo.assert_calls(&["claim", "abandon"]);
    }
}

#[tokio::test]
async fn worker_rejects_inconsistent_footer_metadata_and_acknowledges_stop() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let ticket = ExportTicket::new(1).unwrap();
    let mutations: [(&str, &[u8], usize, u8); 3] = [
        ("column path", b"\x19\x18\x06tenant", 3, b'x'),
        // Change the first column's BYTE_ARRAY type to BOOLEAN.
        ("column type", b"\x26\x00\x1c\x15\x0c\x19", 4, 0),
        // Change the first of the two group sizes, the uncompressed total.
        ("row group size", b"\x16\xa4\x19\x16\x08\x26", 1, 0xa2),
    ];
    for selection in [LEGACY_SELECTION, SELECTION] {
        let footer_end = selection.len() - 8;
        let footer_len = u32::from_le_bytes(selection[footer_end..][..4].try_into().unwrap());
        let footer_start = footer_end - usize::try_from(footer_len).unwrap();
        for (field, pattern, index, replacement) in mutations {
            let mut payload = selection.to_vec();
            let offset = selection[footer_start..footer_end]
                .windows(pattern.len())
                .position(|window| window == pattern)
                .unwrap();
            payload[footer_start + offset + index] = replacement;
            let repo = FrozenSelection::new(payload);
            assert_eq!(
                export_once(&repo, &ExactExportCodec, &tenant, ticket).await,
                Err(ExportFailure::Coverage),
                "mutated {field} was accepted"
            );
            repo.assert_calls(&["claim", "abandon"]);
        }
    }
}

#[tokio::test]
async fn worker_reports_frozen_file_size_limit_and_abandons_attempt() {
    let padding = vec![0; crate::MAX_FILE_BYTES - SELECTION.len() + 1];
    let (magic, contents) = SELECTION.split_at(4);
    let repo = FrozenSelection::new([magic, &padding, contents].concat());
    assert_eq!(
        export_once(
            &repo,
            &ExactExportCodec,
            &TenantId::new("tenant-a").unwrap(),
            ExportTicket::new(1).unwrap(),
        )
        .await,
        Err(ExportFailure::Limit)
    );
    repo.assert_calls(&["claim", "abandon"]);
}

#[tokio::test]
async fn worker_reports_export_limit_and_abandons_attempt() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let rows = (0..17)
        .map(|index| evidence::evidence(index, PropertyValue::Integer(42)))
        .collect::<Vec<_>>();
    let repo = FrozenSelection::new(crate::encode(&tenant, &rows).unwrap());
    assert_eq!(
        export_once(
            &repo,
            &ExactExportCodec,
            &tenant,
            ExportTicket::new(1).unwrap(),
        )
        .await,
        Err(ExportFailure::Limit)
    );
    repo.assert_calls(&["claim", "abandon"]);
}
