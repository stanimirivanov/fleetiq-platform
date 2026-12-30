//! Request-local extrema for arbitrary UTC windows. No persisted rollup or interpolation.
use crate::{
    StoredPropertyChange,
    downsampling::{SummaryFailure, validate_numeric_value},
};
use bigdecimal::BigDecimal;
use fleetiq_domain::PropertyValue;
use fleetiq_telemetry::ObservationQuality;

/// One half-open, potentially empty display interval.
#[derive(Debug)]
pub struct DisplayBucket {
    /// Inclusive event time.
    pub start: i64,
    /// Exclusive event time.
    pub end: i64,
    /// Number of exact good-quality values.
    pub count: u32,
    /// Other observations excluded from extrema.
    pub excluded: u32,
    /// Minimum over good values only.
    pub min: Option<BigDecimal>,
    /// Maximum over good values only.
    pub max: Option<BigDecimal>,
}

/// Distribute an ordered or unordered bounded set of unique interpretations
/// over at most 64 columns, with a possibly shorter final column.
///
/// # Errors
/// Invalid bounds, a sample outside the window or too many source rows.
pub fn extrema(
    start: i64,
    end: i64,
    columns: u8,
    kind: &str,
    unit: Option<&str>,
    rows: &[StoredPropertyChange],
) -> Result<Vec<DisplayBucket>, SummaryFailure> {
    let span = end.checked_sub(start).ok_or(SummaryFailure::Bounds)?;
    if !(1..=604_800_000).contains(&span) || !(1..=64).contains(&columns) || rows.len() > 2048 {
        return Err(SummaryFailure::Bounds);
    }
    if !matches!(kind, "integer" | "decimal") {
        return Ok(Vec::new());
    }
    let width = (span - 1) / i64::from(columns) + 1;
    let mut buckets = (0..=(span - 1) / width)
        .map(|i| {
            let left = start + i * width;
            DisplayBucket {
                start: left,
                end: left.saturating_add(width).min(end),
                count: 0,
                excluded: 0,
                min: None,
                max: None,
            }
        })
        .collect::<Vec<_>>();
    for row in rows {
        let at = row.event_at().get();
        if !(start..end).contains(&at) {
            return Err(SummaryFailure::InvalidEvidence);
        }
        let index = usize::try_from((at - start) / width).map_err(|_| SummaryFailure::Bounds)?;
        let b = buckets.get_mut(index).ok_or(SummaryFailure::Bounds)?;
        let o = row.observation();
        if o.quality() != ObservationQuality::Good
            || o.source_unit().map(fleetiq_domain::UnitId::as_str) != unit
            || validate_numeric_value(o.value()).is_err()
        {
            b.excluded += 1;
            continue;
        }
        let value = match (kind, o.value()) {
            ("integer", PropertyValue::Integer(v)) => BigDecimal::from(*v),
            ("decimal", PropertyValue::Decimal(v)) => v.clone(),
            _ => {
                b.excluded += 1;
                continue;
            }
        };
        b.count += 1;
        if b.min.as_ref().is_none_or(|v| value < *v) {
            b.min = Some(value.clone());
        }
        if b.max.as_ref().is_none_or(|v| value > *v) {
            b.max = Some(value);
        }
    }
    Ok(buckets)
}
