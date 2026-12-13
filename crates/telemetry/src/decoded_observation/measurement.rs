use std::{error::Error, fmt};

use fleetiq_domain::{PropertyValue, UnitId};

/// A value decoded from a device message before semantic attribution.
///
/// This type intentionally shares [`fleetiq_domain::PropertyValue`] variants
/// with the semantic model so both stages agree on the available value kinds.
/// The host retains the immutable wire bytes in the [`crate::AcceptedMessage`]
/// independently of the typed outputs emitted by the protocol package.
pub type DecodedValue = PropertyValue;

/// Source-reported confidence in a decoded value.
///
/// This status records protocol or device evidence only. Semantic validation,
/// timestamp policy, freshness, and calculator confidence remain later stages.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ObservationQuality {
    /// The decoder found no source-level reason to distrust the value.
    Good,
    /// The source supplied a value with a warning or reduced confidence.
    Uncertain,
    /// The source explicitly marked the decoded value invalid.
    Invalid,
}

/// A decoded value with the source metadata needed before semantic binding.
///
/// Its [`Debug`] representation reports the value kind and source quality.
/// Use the accessors to retrieve the reading and source unit.
#[derive(Clone, Eq, PartialEq)]
pub struct DecodedMeasurement {
    value: DecodedValue,
    source_unit: Option<UnitId>,
    quality: ObservationQuality,
}

impl DecodedMeasurement {
    /// Constructs decoded measurement data after validating its unit.
    ///
    /// # Examples
    ///
    /// ```
    /// use fleetiq_domain::UnitId;
    /// use fleetiq_telemetry::{DecodedMeasurement, DecodedValue, ObservationQuality};
    ///
    /// let unit = UnitId::new("volt")?;
    /// let measurement = DecodedMeasurement::new(
    ///     DecodedValue::Integer(48),
    ///     Some(unit),
    ///     ObservationQuality::Good,
    /// )?;
    ///
    /// assert_eq!(measurement.value(), &DecodedValue::Integer(48));
    /// assert_eq!(measurement.source_unit().map(UnitId::as_str), Some("volt"));
    /// assert_eq!(measurement.quality(), ObservationQuality::Good);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// A source unit requires a numeric value.
    ///
    /// ```
    /// use fleetiq_domain::UnitId;
    /// use fleetiq_telemetry::{
    ///     DecodedMeasurement, DecodedMeasurementError, DecodedValue, ObservationQuality,
    /// };
    ///
    /// let unit = UnitId::new("volt")?;
    /// let result = DecodedMeasurement::new(
    ///     DecodedValue::Text("online".to_owned()),
    ///     Some(unit),
    ///     ObservationQuality::Good,
    /// );
    ///
    /// assert_eq!(result, Err(DecodedMeasurementError::UnitRequiresNumericValue));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`DecodedMeasurementError::UnitRequiresNumericValue`] when a
    /// source unit is attached to Boolean or text output.
    pub fn new(
        value: DecodedValue,
        source_unit: Option<UnitId>,
        quality: ObservationQuality,
    ) -> Result<Self, DecodedMeasurementError> {
        if source_unit.is_some() && !value.is_numeric() {
            return Err(DecodedMeasurementError::UnitRequiresNumericValue);
        }

        Ok(Self {
            value,
            source_unit,
            quality,
        })
    }

    /// Returns the typed value before conversion or semantic binding.
    pub const fn value(&self) -> &DecodedValue {
        &self.value
    }

    /// Returns the source unit declared by the protocol package, when present.
    pub const fn source_unit(&self) -> Option<&UnitId> {
        self.source_unit.as_ref()
    }

    /// Returns the source-reported quality.
    pub const fn quality(&self) -> ObservationQuality {
        self.quality
    }
}

impl fmt::Debug for DecodedMeasurement {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DecodedMeasurement")
            .field("kind", &self.value.kind())
            .field("quality", &self.quality)
            .finish_non_exhaustive()
    }
}

/// Describes why decoded measurement metadata is structurally invalid.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecodedMeasurementError {
    /// Units are meaningful only for integer and decimal values.
    UnitRequiresNumericValue,
}

impl fmt::Display for DecodedMeasurementError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a decoded source unit requires a numeric value")
    }
}

impl Error for DecodedMeasurementError {}
