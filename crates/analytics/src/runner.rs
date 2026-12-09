//! One-shot first-party execution; clocks, selection and durability stay at ports.
use crate::decimal_budget::{CALCULATOR_COEFFICIENT_CHARACTERS, bounded_coefficient_digits};
use crate::{
    CalculatedProperty, CalculatorConfigurationId, CalculatorEvaluation,
    CalculatorEvaluationRecord, CalculatorEvaluationStore, CalculatorExecutionFailure,
    CalculatorExecutionKey, CalculatorExecutionOutcome, CalculatorImplementation, CalculatorInput,
    CalculatorInputManifest, CalculatorWindow, EvaluationAppendOutcome, ExecutionContractError,
    assemble_outputs,
};
use bigdecimal::BigDecimal;
use fleetiq_domain::{AssetId, PropertyDefinition, PropertyValue, UnixTimeMillis};
use std::{error::Error, fmt};

/// Host-selected logical request. Retries retain every field, including first time.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CalculatorRunRequest {
    /// Evaluation identity, tenant, scope, release and first processing time.
    pub evaluation: CalculatorEvaluation,
    /// Immutable configuration identity whose parameters are pinned by the store.
    pub configuration: CalculatorConfigurationId,
    /// Finalized half-open event-time selection.
    pub window: CalculatorWindow,
    /// Recorded-time visibility cutoff; not a wall-clock source.
    pub known_at: UnixTimeMillis,
    /// Required sample count, from 1 through 1024.
    pub minimum_samples: u16,
    /// Tenant-owned asset receiving the exact registered output property.
    pub target: AssetId,
}
/// A calculator request, its paired evidence and values, and the pinned ABI
/// and output definition.
///
/// The [`CalculatorPreparation`] adapter verifies the exact fact content,
/// tenant ownership, visibility at the cutoff, and completeness. It pins the
/// exact ABI and output definition and commits the selection before returning
/// it. [`Self::new`] validates only the in-memory manifest and keeps the values
/// paired with their evidence.
#[derive(Clone, Debug)]
pub struct PreparedCalculatorEvaluation {
    request: CalculatorRunRequest,
    implementation: CalculatorImplementation,
    manifest: CalculatorInputManifest,
    samples: Vec<Option<PropertyValue>>,
    output: PropertyDefinition,
}
impl PreparedCalculatorEvaluation {
    /// Validates the in-memory manifest and orders pairs by event time and
    /// evidence ID, keeping each value aligned with its reference.
    ///
    /// Supply integer or decimal samples, using `None` to retain evidence for
    /// an unusable value. Empty selections are valid. When calculation reaches
    /// a nonnumeric sample, mean returns [`CalculatorRunError::Context`] and
    /// MAD produces a terminal [`CalculatorExecutionFailure::IncompatibleInput`].
    ///
    /// Calculation validates the decimal output kind when producing a value.
    /// MAD also requires a dimensionless output, even for insufficient
    /// evidence. For mean, the host enforces matching canonical units on the
    /// exact registered input and output definitions.
    ///
    /// Terminal record validation requires the request's event time to equal
    /// the window end, its processing time to be at or after the cutoff, and
    /// its minimum sample count to be in `1..=1024`. The runner reports failed
    /// terminal record or output validation as [`CalculatorRunError::Context`].
    ///
    /// # Errors
    /// Rejects cutoffs before window finalization, more than 1024 pairs,
    /// duplicate evidence identities, and evidence outside the half-open
    /// request window.
    ///
    /// # Examples
    ///
    /// ```
    /// use fleetiq_analytics::{
    ///     CalculatorConfigurationId, CalculatorEvaluation, CalculatorEvaluationId,
    ///     CalculatorEvidenceId, CalculatorId, CalculatorImplementation, CalculatorInput,
    ///     CalculatorRef, CalculatorRunRequest, CalculatorVersion, CalculatorWindow,
    ///     PreparedCalculatorEvaluation, calculate_prepared,
    /// };
    /// use fleetiq_domain::{
    ///     AssetId, DefinitionName, DefinitionVersion, PropertyDefinition, PropertyDefinitionId,
    ///     PropertyDefinitionRef, PropertyValue, PropertyValueKind, TenantId, UnixTimeMillis,
    /// };
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let time = UnixTimeMillis::new;
    /// let asset = AssetId::new("asset-a")?;
    /// let request = CalculatorRunRequest {
    ///     evaluation: CalculatorEvaluation::new(
    ///         CalculatorEvaluationId::new("evaluation-a")?,
    ///         TenantId::new("tenant-a")?,
    ///         asset.clone(),
    ///         CalculatorRef::new(CalculatorId::new("mean")?, CalculatorVersion::new("1")?),
    ///         time(10),
    ///         time(11),
    ///     ),
    ///     configuration: CalculatorConfigurationId::new("config-a")?,
    ///     window: CalculatorWindow::new(time(0), time(10), time(10))?,
    ///     known_at: time(10),
    ///     minimum_samples: 1,
    ///     target: asset,
    /// };
    /// let evidence = CalculatorInput::new(CalculatorEvidenceId::new("fact-a")?, time(2));
    /// let output = PropertyDefinition::new(
    ///     PropertyDefinitionRef::new(PropertyDefinitionId::new("mean")?, DefinitionVersion::new(1)?),
    ///     DefinitionName::new("Mean")?,
    ///     PropertyValueKind::Decimal,
    ///     None,
    /// )?;
    /// let prepared = PreparedCalculatorEvaluation::new(
    ///     request,
    ///     CalculatorImplementation::WindowMeanV1,
    ///     output,
    ///     vec![(evidence, Some(PropertyValue::Integer(19)))],
    /// )?;
    /// let record = calculate_prepared(prepared)?;
    /// assert_eq!(record.outputs()[0].property().value(), &PropertyValue::Decimal(19.into()));
    /// # Ok(())
    /// # }
    /// ```
    pub fn new(
        request: CalculatorRunRequest,
        implementation: CalculatorImplementation,
        output: PropertyDefinition,
        pairs: Vec<(CalculatorInput, Option<PropertyValue>)>,
    ) -> Result<Self, ExecutionContractError> {
        let (manifest, samples) =
            CalculatorInputManifest::from_pairs(request.window, request.known_at, pairs)?;
        Ok(Self {
            request,
            implementation,
            manifest,
            samples,
            output,
        })
    }

    /// Returns the original request retained on retry.
    pub const fn request(&self) -> &CalculatorRunRequest {
        &self.request
    }

    /// Returns the ABI pinned by the registered release.
    pub const fn implementation(&self) -> CalculatorImplementation {
        self.implementation
    }

    /// Returns the canonical references for this preparation.
    pub const fn manifest(&self) -> &CalculatorInputManifest {
        &self.manifest
    }

    /// Returns values in manifest order, including unusable entries as `None`.
    ///
    /// The value collection is read-only so it stays aligned with its evidence.
    ///
    /// ```compile_fail
    /// use fleetiq_analytics::PreparedCalculatorEvaluation;
    ///
    /// fn remove_values(prepared: &mut PreparedCalculatorEvaluation) {
    ///     prepared.samples.clear();
    /// }
    /// ```
    pub fn samples(&self) -> &[Option<PropertyValue>] {
        &self.samples
    }
}
/// Consistent bounded selection and durable preparation; never reselect a retry.
pub trait CalculatorPreparation: Send + Sync {
    /// Bounded source, identity collision or storage failure.
    type Error: Error + Send + Sync + 'static;
    /// Commits at most 1024 exact inputs before returning algorithm material.
    /// # Errors
    /// Rejects overflow, incompatible targets, changed requests and storage failure.
    fn prepare<'a>(
        &'a self,
        request: &'a CalculatorRunRequest,
    ) -> impl std::future::Future<Output = Result<PreparedCalculatorEvaluation, Self::Error>> + Send + 'a;
}
/// Computes the reviewed mean: exact sum, then truncation toward zero at 18 places.
/// Numeric coefficients are bounded to 1024 characters, including the minus
/// sign, and scale to +/-256.
/// # Errors
/// Rejects malformed host context; insufficient/unusable samples produce a
/// terminal insufficient outcome, numeric resource excess a bounded failure.
pub fn calculate_mean(
    prepared: PreparedCalculatorEvaluation,
) -> Result<CalculatorEvaluationRecord, CalculatorRunError> {
    if prepared.implementation != CalculatorImplementation::WindowMeanV1 {
        return Err(CalculatorRunError::Context);
    }
    let request = prepared.request;
    let mut outcome = CalculatorExecutionOutcome::InsufficientEvidence;
    let mut properties = Vec::new();
    let sample_count = prepared.samples.len();
    if sample_count != 0
        && sample_count >= usize::from(request.minimum_samples)
        && prepared.samples.iter().all(Option::is_some)
    {
        let mut sum = BigDecimal::from(0);
        let mut limited = false;
        for sample in prepared.samples.into_iter().flatten() {
            let value = match sample {
                PropertyValue::Integer(value) => BigDecimal::from(value),
                PropertyValue::Decimal(value) => {
                    if bounded_coefficient_digits(&value, CALCULATOR_COEFFICIENT_CHARACTERS)
                        .is_none()
                    {
                        limited = true;
                        break;
                    }
                    value
                }
                _ => return Err(CalculatorRunError::Context),
            };
            sum += value;
        }
        if limited {
            outcome = CalculatorExecutionOutcome::Failed(CalculatorExecutionFailure::ResourceLimit);
        } else {
            let (coefficient, _) = sum.with_scale(18).into_bigint_and_exponent();
            let count = i64::try_from(sample_count).map_err(|_| CalculatorRunError::Context)?;
            let mean = BigDecimal::new(coefficient / count, 18);
            properties.push(
                CalculatedProperty::new(
                    request.target.clone(),
                    &prepared.output,
                    PropertyValue::Decimal(mean),
                    prepared.output.canonical_unit().cloned(),
                )
                .map_err(|_| CalculatorRunError::Context)?,
            );
            outcome = CalculatorExecutionOutcome::Complete;
        }
    }
    finish(request, prepared.manifest, outcome, properties)
}
pub(crate) fn finish(
    request: CalculatorRunRequest,
    manifest: CalculatorInputManifest,
    outcome: CalculatorExecutionOutcome,
    properties: Vec<CalculatedProperty>,
) -> Result<CalculatorEvaluationRecord, CalculatorRunError> {
    let key = CalculatorExecutionKey::new(
        request.evaluation.tenant_id().clone(),
        request.evaluation.scope_asset_id().clone(),
        request.evaluation.calculator().clone(),
        request.configuration,
        manifest,
    );
    let outputs = assemble_outputs(&request.evaluation, properties)
        .map_err(|_| CalculatorRunError::Context)?;
    CalculatorEvaluationRecord::new(
        key,
        request.evaluation,
        outcome,
        outputs,
        request.minimum_samples,
    )
    .map_err(|_| CalculatorRunError::Context)
}
/// Dispatches the exact admitted first-party ABI, preserving terminal evidence.
/// # Errors
/// Rejects incompatible host context; missing data never becomes a healthy flag.
pub fn calculate_prepared(
    prepared: PreparedCalculatorEvaluation,
) -> Result<CalculatorEvaluationRecord, CalculatorRunError> {
    match prepared.implementation {
        CalculatorImplementation::WindowMeanV1 => return calculate_mean(prepared),
        CalculatorImplementation::WindowMadV1 => {}
    }
    if prepared.output.canonical_unit().is_some() {
        return Err(CalculatorRunError::Context);
    }
    let mut properties = Vec::new();
    let outcome = match crate::detect_mad(&prepared.samples, prepared.request.minimum_samples) {
        Ok(Some(evidence)) => {
            properties.push(
                CalculatedProperty::new(
                    prepared.request.target.clone(),
                    &prepared.output,
                    PropertyValue::Decimal(BigDecimal::from(u8::from(evidence.anomalous))),
                    None,
                )
                .map_err(|_| CalculatorRunError::Context)?,
            );
            CalculatorExecutionOutcome::Complete
        }
        Ok(None) => CalculatorExecutionOutcome::InsufficientEvidence,
        Err(failure) => CalculatorExecutionOutcome::Failed(failure),
    };
    finish(prepared.request, prepared.manifest, outcome, properties)
}
/// Executes one prepared evaluation and atomically appends its terminal record.
/// # Errors
/// Rejects a preparation that substitutes a different request. Storage ambiguity
/// is returned; retry the identical request to reuse preparation.
pub async fn run_calculator_once<P: CalculatorPreparation, S: CalculatorEvaluationStore>(
    preparation: &P,
    store: &S,
    request: &CalculatorRunRequest,
) -> Result<EvaluationAppendOutcome, CalculatorRunError> {
    let prepared = preparation
        .prepare(request)
        .await
        .map_err(|_| CalculatorRunError::Preparation)?;
    if prepared.request() != request {
        return Err(CalculatorRunError::Preparation);
    }
    let record = calculate_prepared(prepared)?;
    store
        .append(&record)
        .await
        .map_err(|_| CalculatorRunError::Storage)
}
/// Safe failure classification without input values or process diagnostics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CalculatorRunError {
    /// Preparation failed or conflicted; no selection may be silently substituted.
    Preparation,
    /// Invalid/incompatible host context.
    Context,
    /// Terminal append failed; its commit may be ambiguous.
    Storage,
}
impl fmt::Display for CalculatorRunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "calculator turn failed: {self:?}")
    }
}
impl Error for CalculatorRunError {}

#[cfg(test)]
mod tests;
