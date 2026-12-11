use crate::history::property_change_log::interpretation_key;
use fleetiq_history::{
    StoredPropertyChange,
    downsampling::{
        NumericRequest, NumericSample, SummaryArchiveDecoder, SummaryFailure,
        validate_numeric_value,
    },
};
use serde_json::Value;
use std::collections::HashSet;

pub(super) enum Coverage {
    Hot,
    Restored { file: Vec<u8>, members: Vec<Value> },
}

pub(super) fn prepare(
    request: &NumericRequest,
    hot: Vec<StoredPropertyChange>,
    coverage: Coverage,
    decoder: &impl SummaryArchiveDecoder,
) -> Result<Vec<NumericSample>, SummaryFailure> {
    let restored = restored_rows(request, coverage, decoder)?;
    let mut rows = hot
        .into_iter()
        .map(|row| {
            validate_numeric_value(row.observation().value())?;
            Ok((interpretation_key(&row), row))
        })
        .collect::<Result<Vec<_>, _>>()?;

    let spec = request.spec();
    for (identity, row) in restored.into_iter().filter(|(_, row)| {
        row.target() == request.target()
            && row.event_at().get() >= spec.start()
            && row.event_at().get() < spec.end()
    }) {
        // Equality may equate decimals with different original scales.
        validate_numeric_value(row.observation().value())?;
        if let Some((_, existing)) = rows.iter().find(|(_, existing)| existing.id() == row.id()) {
            if existing != &row {
                return Err(SummaryFailure::InvalidEvidence);
            }
        } else {
            rows.push((identity, row));
        }
    }

    Ok(rows
        .into_iter()
        .map(|(identity, row)| NumericSample {
            identity: identity.to_string(),
            event_at_ms: row.event_at().get(),
            value: row.observation().value().clone(),
            unit: row.observation().source_unit().cloned(),
            quality: row.observation().quality(),
        })
        .collect())
}

fn restored_rows(
    request: &NumericRequest,
    coverage: Coverage,
    decoder: &impl SummaryArchiveDecoder,
) -> Result<Vec<(Value, StoredPropertyChange)>, SummaryFailure> {
    let Coverage::Restored { file, members } = coverage else {
        return Ok(Vec::new());
    };
    let restored = decoder.decode(request.tenant(), &file)?;
    if restored.len() != members.len() {
        return Err(SummaryFailure::CoverageUnavailable);
    }
    let mut remaining = members.into_iter().collect::<HashSet<_>>();
    restored
        .into_iter()
        .map(|row| {
            let identity = interpretation_key(&row);
            if row.tenant_id() != request.tenant() || !remaining.remove(&identity) {
                return Err(SummaryFailure::CoverageUnavailable);
            }
            Ok((identity, row))
        })
        .collect()
}
