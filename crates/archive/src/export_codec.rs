//! Existing exact Parquet profile reused for frozen export selections and artifacts.
use crate::CodecError;
use fleetiq_domain::TenantId;
use fleetiq_history::{
    StoredPropertyChange,
    exports::{ExportCodec, ExportFailure},
};
use std::io::Write;
/// Trusted exact version-one codec; introduces no format or I/O protocol.
#[derive(Debug)]
pub struct ExactExportCodec;
impl ExportCodec for ExactExportCodec {
    fn encode(
        &self,
        tenant: &TenantId,
        rows: &[StoredPropertyChange],
    ) -> Result<Vec<u8>, ExportFailure> {
        encode_into(Vec::new(), tenant, rows)
    }
    fn decode(
        &self,
        tenant: &TenantId,
        bytes: &[u8],
    ) -> Result<Vec<StoredPropertyChange>, ExportFailure> {
        crate::decode_checked(tenant, bytes).map_err(export_failure)
    }
}

fn encode_into<W: Write + Send>(
    sink: W,
    tenant: &TenantId,
    rows: &[StoredPropertyChange],
) -> Result<W, ExportFailure> {
    crate::encode_checked(sink, tenant, rows).map_err(export_failure)
}

fn export_failure(error: CodecError) -> ExportFailure {
    match error {
        CodecError::Limit => ExportFailure::Limit,
        CodecError::Evidence => ExportFailure::Coverage,
        CodecError::Writer => ExportFailure::Storage,
    }
}

#[cfg(test)]
mod tests;
