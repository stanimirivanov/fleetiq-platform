use super::*;
use fleetiq_domain::PropertyValue;
use fleetiq_history::exports::{
    ExportClaim, ExportLease, ExportRepository, ExportTicket, export_once,
};
use std::{
    future::{Future, ready},
    io::{self, Write},
    sync::atomic::{AtomicBool, Ordering},
};

#[path = "../../tests/support/evidence.rs"]
mod evidence;

const SELECTION: &[u8] =
    include_bytes!("../../tests/fixtures/property-history-v1-parquet-60.2.parquet");

struct FrozenSelection {
    payload: Vec<u8>,
    published: AtomicBool,
    abandoned: AtomicBool,
}

impl FrozenSelection {
    fn new(payload: Vec<u8>) -> Self {
        Self {
            payload,
            published: AtomicBool::new(false),
            abandoned: AtomicBool::new(false),
        }
    }
}

impl ExportRepository for FrozenSelection {
    fn claim(
        &self,
        tenant: &TenantId,
        ticket: ExportTicket,
    ) -> impl Future<Output = Result<ExportClaim, ExportFailure>> + Send {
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
        _: &[u8],
    ) -> impl Future<Output = Result<bool, ExportFailure>> + Send {
        self.published.store(true, Ordering::Relaxed);
        ready(Ok(true))
    }

    fn abandon(&self, _: &ExportLease) -> impl Future<Output = Result<(), ExportFailure>> + Send {
        self.abandoned.store(true, Ordering::Relaxed);
        ready(Ok(()))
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

impl ExportCodec for UnavailableWriter {
    fn encode(
        &self,
        tenant: &TenantId,
        rows: &[StoredPropertyChange],
    ) -> Result<Vec<u8>, ExportFailure> {
        encode_into(Self, tenant, rows).map(|_| Vec::new())
    }

    fn decode(
        &self,
        tenant: &TenantId,
        bytes: &[u8],
    ) -> Result<Vec<StoredPropertyChange>, ExportFailure> {
        ExactExportCodec.decode(tenant, bytes)
    }
}

#[tokio::test]
async fn worker_reports_writer_failure_and_abandons_attempt() {
    let repo = FrozenSelection::new(SELECTION.to_vec());
    assert_eq!(
        export_once(
            &repo,
            &UnavailableWriter,
            &TenantId::new("tenant-a").unwrap(),
            ExportTicket::new(1).unwrap(),
        )
        .await,
        Err(ExportFailure::Storage)
    );
    assert!(!repo.published.load(Ordering::Relaxed));
    assert!(repo.abandoned.load(Ordering::Relaxed));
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
    assert!(!repo.published.load(Ordering::Relaxed));
    assert!(repo.abandoned.load(Ordering::Relaxed));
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
    assert!(!repo.published.load(Ordering::Relaxed));
    assert!(repo.abandoned.load(Ordering::Relaxed));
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
    assert!(!repo.published.load(Ordering::Relaxed));
    assert!(repo.abandoned.load(Ordering::Relaxed));
}
