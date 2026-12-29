//! An evaluation names the evidence. Only retained history can supply an interpretation.
use super::{CalculatorEvidenceError, PostgresCalculatorEvidence};
use fleetiq_access::{AuthorizedTenant, ReadTelemetry};
use fleetiq_analytics::{CalculatorEvaluationId, CalculatorEvidenceId};
use fleetiq_domain::{AssetId, RecordRevision, SignalBindingId};
use fleetiq_semantics::{AssetPropertyChangeId, EventTimeBasis};
use fleetiq_telemetry::{
    AcceptedMessageId, DecodedObservationId, ProtocolPackageId, ProtocolPackageRef,
    ProtocolPackageVersion,
};

/// Pinned input identity without values, payloads or calculator preparation.
pub struct CalculatorInputHistory {
    /// Original property selected by the calculator definition.
    pub property_id: String,
    /// Exact property version at evaluation.
    pub property_version: u32,
    /// Event time from the immutable input manifest.
    pub event_at_ms: i64,
    /// Absent when the input is known but its original history is unavailable.
    pub interpretation: Option<AssetPropertyChangeId>,
}

impl std::fmt::Debug for CalculatorInputHistory {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CalculatorInputHistory")
            .field("available", &self.interpretation.is_some())
            .finish_non_exhaustive()
    }
}

impl PostgresCalculatorEvidence {
    /// Resolves one manifest member within an exact tenant, scope and evaluation.
    /// Missing evaluations and nonmembers both return no result.
    ///
    /// # Errors
    /// Fails closed on ambiguous or malformed history and storage errors.
    pub async fn input_history(
        &self,
        auth: &AuthorizedTenant<ReadTelemetry>,
        asset: &AssetId,
        evaluation: &CalculatorEvaluationId,
        evidence: &CalculatorEvidenceId,
    ) -> Result<Option<CalculatorInputHistory>, CalculatorEvidenceError> {
        let mut rows = sqlx::query_file!(
            "src/calculator_evidence/input-history.sql",
            auth.tenant_id().as_str(),
            asset.as_str(),
            evaluation.as_str(),
            evidence.as_str()
        )
        .fetch_all(&self.0)
        .await
        .map_err(|_| CalculatorEvidenceError)?;
        let Some(row) = rows.pop() else {
            return Ok(None);
        };
        // The evidence index is not unique. Never pick an arbitrary match.
        if !rows.is_empty() {
            return Err(CalculatorEvidenceError);
        }
        let interpretation = if let Some(message) = row.message_id {
            let source = DecodedObservationId::new(
                AcceptedMessageId::new(message).map_err(|_| CalculatorEvidenceError)?,
                ProtocolPackageRef::new(
                    ProtocolPackageId::new(row.package_id.ok_or(CalculatorEvidenceError)?)
                        .map_err(|_| CalculatorEvidenceError)?,
                    ProtocolPackageVersion::new(
                        row.package_version.ok_or(CalculatorEvidenceError)?,
                    )
                    .map_err(|_| CalculatorEvidenceError)?,
                ),
                u32::try_from(row.output_index.ok_or(CalculatorEvidenceError)?)
                    .map_err(|_| CalculatorEvidenceError)?,
            );
            let revision = row
                .revision
                .ok_or(CalculatorEvidenceError)?
                .parse()
                .map_err(|_| CalculatorEvidenceError)?;
            Some(AssetPropertyChangeId::from_parts(
                source,
                SignalBindingId::new(row.binding_id.ok_or(CalculatorEvidenceError)?)
                    .map_err(|_| CalculatorEvidenceError)?,
                RecordRevision::new(revision).map_err(|_| CalculatorEvidenceError)?,
                EventTimeBasis::from_name(&row.basis.ok_or(CalculatorEvidenceError)?)
                    .ok_or(CalculatorEvidenceError)?,
            ))
        } else {
            None
        };
        Ok(Some(CalculatorInputHistory {
            property_id: row.property_id,
            property_version: u32::try_from(row.property_version)
                .map_err(|_| CalculatorEvidenceError)?,
            event_at_ms: row.event_at_ms,
            interpretation,
        }))
    }
}
