//! Immutable numeric-fixed-v1 JSONB contract, shared by publication and pinned reads.

use fleetiq_domain::{PropertyValue, PropertyValueKind, UnitId};
use fleetiq_history::{
    downsampling::{
        NumericBucket, NumericRequest, NumericSample, NumericSpec, SummaryFailure, SummaryReceipt,
        summarize,
    },
    summary_read::NumericSummary,
};
use fleetiq_telemetry::ObservationQuality;
use serde_json::{Value, json};

const INTEGER: &str = "integer";
const DECIMAL: &str = "decimal";

pub(super) fn encode(
    request: &NumericRequest,
    kind: PropertyValueKind,
    unit: Option<&UnitId>,
    mut samples: Vec<NumericSample>,
) -> Result<Value, SummaryFailure> {
    let buckets = summarize(request.spec(), kind, unit, &samples)?;
    let kind = match kind {
        PropertyValueKind::Integer => INTEGER,
        PropertyValueKind::Decimal => DECIMAL,
        _ => return Err(SummaryFailure::InvalidEvidence),
    };

    samples.sort_by(|first, second| first.identity.cmp(&second.identity));
    let inputs = samples
        .iter()
        .map(encode_input)
        .collect::<Result<Vec<_>, _>>()?;
    let ticket = request.restore();
    let scope = if ticket.is_some() {
        "hot_and_selected_manifest_snapshot"
    } else {
        "hot_snapshot"
    };
    let body = json!({
        "algorithm": "numeric-fixed-v1",
        "kind": kind,
        "unit": unit.map(UnitId::as_str),
        "coverage": {
            "scope": scope,
            "manifest_id": ticket.map(|t| t.manifest().to_string()),
            "restore_generation": ticket.map(|t| t.generation().to_string()),
        },
        "inputs": inputs,
        "buckets": buckets.iter().map(encode_bucket).collect::<Vec<_>>(),
    });
    if serde_json::to_vec(&body)
        .map_err(|_| SummaryFailure::Storage)?
        .len()
        > 1_048_576
    {
        return Err(SummaryFailure::InputLimit);
    }
    Ok(body)
}

fn encode_input(sample: &NumericSample) -> Result<Value, SummaryFailure> {
    let value = match &sample.value {
        PropertyValue::Integer(value) => value.to_string(),
        PropertyValue::Decimal(value) => decimal_string(value),
        _ => return Err(SummaryFailure::InvalidEvidence),
    };
    let quality = match sample.quality {
        ObservationQuality::Good => "good",
        ObservationQuality::Uncertain => "uncertain",
        ObservationQuality::Invalid => "invalid",
    };
    Ok(json!({
        "id": sample.identity,
        "event_at_ms": sample.event_at_ms.to_string(),
        "value": value,
        "quality": quality,
    }))
}

fn encode_bucket(bucket: &NumericBucket) -> Value {
    json!({
        "start_ms": bucket.start.to_string(),
        "end_ms": bucket.end.to_string(),
        "total": bucket.total,
        "count": bucket.count,
        "excluded": bucket.excluded,
        "min": bucket.minimum.as_ref().map(decimal_string),
        "max": bucket.maximum.as_ref().map(decimal_string),
        "sum": decimal_string(&bucket.sum),
    })
}

fn decimal_string(number: &bigdecimal::BigDecimal) -> String {
    number.normalized().to_plain_string()
}

pub(super) fn decode(
    body: &Value,
    spec: NumericSpec,
    receipt: SummaryReceipt,
    observed_at_ms: i64,
) -> Result<NumericSummary, SummaryFailure> {
    let kind = decode_kind(body["kind"].as_str())?;
    let unit = match body.get("unit") {
        None | Some(Value::Null) => None,
        Some(unit) => Some(
            UnitId::new(unit.as_str().ok_or(SummaryFailure::InvalidEvidence)?)
                .map_err(|_| SummaryFailure::InvalidEvidence)?,
        ),
    };
    let buckets = body["buckets"]
        .as_array()
        .ok_or(SummaryFailure::InvalidEvidence)?
        .iter()
        .map(decode_bucket)
        .collect::<Result<Vec<_>, _>>()?;
    if buckets.len()
        != usize::try_from((spec.end() - spec.start()) / spec.width())
            .map_err(|_| SummaryFailure::InvalidEvidence)?
    {
        return Err(SummaryFailure::InvalidEvidence);
    }
    Ok(NumericSummary {
        receipt,
        observed_at_ms,
        kind,
        unit,
        buckets,
    })
}

pub(super) fn decode_kind(kind: Option<&str>) -> Result<PropertyValueKind, SummaryFailure> {
    match kind {
        Some(INTEGER) => Ok(PropertyValueKind::Integer),
        Some(DECIMAL) => Ok(PropertyValueKind::Decimal),
        _ => Err(SummaryFailure::InvalidEvidence),
    }
}

fn decode_bucket(bucket: &Value) -> Result<NumericBucket, SummaryFailure> {
    let integer = |name: &str| {
        bucket[name]
            .as_str()
            .and_then(|value| value.parse().ok())
            .ok_or(SummaryFailure::InvalidEvidence)
    };
    let count = |name: &str| {
        bucket[name]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .ok_or(SummaryFailure::InvalidEvidence)
    };
    let number = |name: &str| {
        bucket[name]
            .as_str()
            .and_then(|value| value.parse::<bigdecimal::BigDecimal>().ok())
            .ok_or(SummaryFailure::InvalidEvidence)
    };
    let optional_number = |name: &str| {
        if bucket[name].is_null() {
            Ok(None)
        } else {
            number(name).map(Some)
        }
    };
    Ok(NumericBucket {
        start: integer("start_ms")?,
        end: integer("end_ms")?,
        total: count("total")?,
        count: count("count")?,
        excluded: count("excluded")?,
        minimum: optional_number("min")?,
        maximum: optional_number("max")?,
        sum: number("sum")?,
    })
}
