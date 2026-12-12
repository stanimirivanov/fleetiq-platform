//! Shared value bounds and conversion for live and replay child output.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{
    DecodedMeasurement, DecodedOutput, DecodedValue, DeviceEndpointId, ObservationQuality,
    SourceSignalId, UnitId, UnixTimeMillis,
};

const TEXT_MAX_BYTES: usize = 8192;
const DECIMAL_MAX_BYTES: usize = 256;
// 2^851 exceeds 10^256, and default formatting preserves all coefficient digits.
const DECIMAL_MAX_COEFFICIENT_BITS: u64 = 851;
const DECIMAL_MAX_ABSOLUTE_SCALE: u64 = 128;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum ReplayValue {
    Boolean(bool),
    Integer(i64),
    Decimal(String),
    Text(String),
}

impl ReplayValue {
    fn try_from_native(value: &DecodedValue) -> Result<Self, InvalidReplayOutput> {
        Ok(match value {
            DecodedValue::Boolean(value) => Self::Boolean(*value),
            DecodedValue::Integer(value) => Self::Integer(*value),
            DecodedValue::Decimal(value) => {
                let (coefficient, scale) = value.as_bigint_and_scale();
                let coefficient_bits = coefficient.bits();
                if coefficient_bits > DECIMAL_MAX_COEFFICIENT_BITS {
                    return Err(InvalidReplayOutput);
                }
                // BigDecimal displays zero with scale zero regardless of its stored scale.
                if coefficient_bits != 0 {
                    check_decimal_scale(scale)?;
                }
                let encoded = value.to_string();
                check_bytes(&encoded, DECIMAL_MAX_BYTES)?;
                Self::Decimal(encoded)
            }
            DecodedValue::Text(value) => {
                check_bytes(value, TEXT_MAX_BYTES)?;
                Self::Text(value.clone())
            }
        })
    }

    fn into_native(self) -> Result<DecodedValue, InvalidReplayOutput> {
        let value = match self {
            Self::Boolean(value) => DecodedValue::Boolean(value),
            Self::Integer(value) => DecodedValue::Integer(value),
            Self::Decimal(value) => {
                check_bytes(&value, DECIMAL_MAX_BYTES)?;
                DecodedValue::Decimal(value.parse().map_err(|_| InvalidReplayOutput)?)
            }
            Self::Text(value) => {
                check_bytes(&value, TEXT_MAX_BYTES)?;
                DecodedValue::Text(value)
            }
        };
        if let DecodedValue::Decimal(decimal) = &value {
            check_decimal_scale(decimal.fractional_digit_count())?;
        }
        Ok(value)
    }
}

fn check_bytes(value: &str, max_bytes: usize) -> Result<(), InvalidReplayOutput> {
    if value.len() > max_bytes {
        return Err(InvalidReplayOutput);
    }
    Ok(())
}

fn check_decimal_scale(scale: i64) -> Result<(), InvalidReplayOutput> {
    if scale.unsigned_abs() > DECIMAL_MAX_ABSOLUTE_SCALE {
        return Err(InvalidReplayOutput);
    }
    Ok(())
}

impl fmt::Debug for ReplayValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let variant = match self {
            Self::Boolean(_) => "Boolean",
            Self::Integer(_) => "Integer",
            Self::Decimal(_) => "Decimal",
            Self::Text(_) => "Text",
        };
        write!(formatter, "{variant}(<redacted>)")
    }
}

/// One decoded reading in the private live and replay process envelopes.
///
/// The parent must still validate each deserialized reading with
/// [`Self::into_output`] before it uses the reading.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayOutput {
    endpoint: String,
    signal: String,
    value: ReplayValue,
    unit: Option<String>,
    time: Option<i64>,
    quality: String,
}

impl fmt::Debug for ReplayOutput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReplayOutput")
            .field("value", &self.value)
            .finish_non_exhaustive()
    }
}

impl ReplayOutput {
    /// Validates and copies one native output into the private process envelope.
    ///
    /// # Errors
    ///
    /// Rejects text or decimal readings outside the process value limits.
    pub fn try_from_output(output: &DecodedOutput) -> Result<Self, InvalidReplayOutput> {
        let value = ReplayValue::try_from_native(output.value())?;
        Ok(Self {
            endpoint: output.endpoint_id().as_str().into(),
            signal: output.signal_id().as_str().into(),
            value,
            unit: output.source_unit().map(|unit| unit.as_str().into()),
            time: output.device_recorded_at().map(UnixTimeMillis::get),
            quality: match output.quality() {
                ObservationQuality::Good => "good",
                ObservationQuality::Uncertain => "uncertain",
                ObservationQuality::Invalid => "invalid",
            }
            .into(),
        })
    }

    /// Reconstructs one validated native output with payload-free errors.
    ///
    /// # Errors
    ///
    /// Rejects invalid identifiers, values, units or quality alternatives.
    pub fn into_output(self) -> Result<DecodedOutput, InvalidReplayOutput> {
        let value = self.value.into_native()?;
        let quality = match self.quality.as_str() {
            "good" => ObservationQuality::Good,
            "uncertain" => ObservationQuality::Uncertain,
            "invalid" => ObservationQuality::Invalid,
            _ => return Err(InvalidReplayOutput),
        };
        let unit = self
            .unit
            .map(UnitId::new)
            .transpose()
            .map_err(|_| InvalidReplayOutput)?;
        let measurement =
            DecodedMeasurement::new(value, unit, quality).map_err(|_| InvalidReplayOutput)?;
        Ok(DecodedOutput::new(
            DeviceEndpointId::new(self.endpoint).map_err(|_| InvalidReplayOutput)?,
            SourceSignalId::new(self.signal).map_err(|_| InvalidReplayOutput)?,
            measurement,
            self.time.map(UnixTimeMillis::new),
        ))
    }
}

/// Closed, payload-free conversion failure.
#[derive(Clone, Copy, Debug)]
pub struct InvalidReplayOutput;

impl fmt::Display for InvalidReplayOutput {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid bounded replay output")
    }
}

impl std::error::Error for InvalidReplayOutput {}
