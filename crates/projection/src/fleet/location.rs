//! Conservative point attribution: no pair interpolation or coordinate guessing.
use super::{CoordinateEncoding, FleetAsset, LocationMapping};
use crate::{Freshness, freshness};
use fleetiq_domain::{PropertyValue, UnitId, UnixTimeMillis};
use fleetiq_history::StoredPropertyChange;
use fleetiq_semantics::EventTimeBasis;
use fleetiq_telemetry::ObservationQuality;
use std::fmt;

/// Combined source quality for a coherent point with two usable axes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObservedLocationQuality {
    /// Both source observations reported good quality.
    Good,
    /// At least one source observation reported reduced confidence.
    Uncertain,
}

/// A coherent point with exact coordinates and their immutable source changes.
///
/// Created by [`classify_location`]. The point borrows the two classified changes
/// from the fleet asset.
#[derive(Clone, Eq, PartialEq)]
pub struct ObservedLocation<'a> {
    latitude: String,
    longitude: String,
    quality: ObservedLocationQuality,
    freshness: Freshness,
    latitude_change: &'a StoredPropertyChange,
    longitude_change: &'a StoredPropertyChange,
}

impl fmt::Debug for ObservedLocation<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Keep debug output scoped to the point's coordinate and status fields.
        formatter
            .debug_struct("ObservedLocation")
            .field("latitude", &self.latitude)
            .field("longitude", &self.longitude)
            .field("quality", &self.quality)
            .field("freshness", &self.freshness)
            .finish_non_exhaustive()
    }
}

impl<'a> ObservedLocation<'a> {
    /// Exact latitude in degrees in [-90, 90].
    pub fn latitude(&self) -> &str {
        &self.latitude
    }

    /// Exact longitude in degrees in [-180, 180].
    pub fn longitude(&self) -> &str {
        &self.longitude
    }

    /// Conservative combined quality of the two source observations.
    pub const fn quality(&self) -> ObservedLocationQuality {
        self.quality
    }

    /// Age at the response evaluation instant, independent of quality.
    pub const fn freshness(&self) -> Freshness {
        self.freshness
    }

    /// Immutable change that supplied the latitude.
    pub const fn latitude_change(&self) -> &'a StoredPropertyChange {
        self.latitude_change
    }

    /// Immutable change that supplied the longitude.
    pub const fn longitude_change(&self) -> &'a StoredPropertyChange {
        self.longitude_change
    }

    /// Returns the owned exact coordinates in latitude, longitude order.
    pub fn into_coordinates(self) -> (String, String) {
        (self.latitude, self.longitude)
    }
}
/// Missing/invalid coordinate evidence is not an asset-health state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LocationState<'a> {
    /// Installed type does not declare both mapped definitions.
    Unmapped,
    /// Definition kind/unit is incompatible with the explicitly chosen encoding.
    IncompatibleMapping,
    /// At least one current coordinate is absent.
    Missing,
    /// Source identity, device time or source uniqueness cannot establish a pair.
    Incoherent,
    /// Coordinates exceed geographic bounds or 128-byte exact output budget.
    InvalidCoordinates,
    /// A current coordinate is explicitly invalid; do not select an older value.
    InvalidQuality,
    /// A coherent point retaining independent quality and evaluation age.
    Observed(ObservedLocation<'a>),
}
/// Classifies current candidates without converting through floating point.
///
/// Pass the repository's [`FleetSnapshot::mapping_supported`](super::FleetSnapshot::mapping_supported)
/// value as `supported` for the same `mapping` used to load `asset`. The `at`
/// instant is when the response evaluates freshness.
///
/// [`LocationState::Observed`] contains an [`ObservedLocation`] that borrows
/// the exact immutable latitude and longitude changes from `asset`.
#[must_use]
pub fn classify_location<'a>(
    asset: &'a FleetAsset,
    mapping: &LocationMapping,
    supported: bool,
    at: UnixTimeMillis,
) -> LocationState<'a> {
    if !asset.mapped {
        return LocationState::Unmapped;
    }
    if !supported {
        return LocationState::IncompatibleMapping;
    }
    let (Some(lat), Some(lon)) = (&asset.latitude, &asset.longitude) else {
        return LocationState::Missing;
    };
    let a = lat.observation();
    let b = lon.observation();
    if asset.ambiguous
        || lat.tenant_id() != lon.tenant_id()
        || lat.target().asset_id() != &asset.id
        || lon.target().asset_id() != &asset.id
        || lat.target().property() != mapping.latitude()
        || lon.target().property() != mapping.longitude()
        || a.source().device_asset_id() != b.source().device_asset_id()
        || a.source().endpoint_id() != b.source().endpoint_id()
        || a.id().message_id() != b.id().message_id()
        || a.decoded_by() != b.decoded_by()
        || a.id().output_index() == b.id().output_index()
        || a.source().signal_id() == b.source().signal_id()
        || a.device_recorded_at().is_none()
        || a.device_recorded_at() != b.device_recorded_at()
        || lat.id().event_time_basis() != EventTimeBasis::DeviceRecorded
        || lon.id().event_time_basis() != EventTimeBasis::DeviceRecorded
        || lat.event_at() != lon.event_at()
    {
        return LocationState::Incoherent;
    }
    let quality = match (a.quality(), b.quality()) {
        (ObservationQuality::Invalid, _) | (_, ObservationQuality::Invalid) => {
            return LocationState::InvalidQuality;
        }
        (ObservationQuality::Uncertain, _) | (_, ObservationQuality::Uncertain) => {
            ObservedLocationQuality::Uncertain
        }
        (ObservationQuality::Good, ObservationQuality::Good) => ObservedLocationQuality::Good,
    };
    let unit = match mapping.encoding() {
        CoordinateEncoding::Degrees => Some("deg"),
        CoordinateEncoding::E7 => None,
    };
    if a.source_unit().map(UnitId::as_str) != unit || b.source_unit().map(UnitId::as_str) != unit {
        return LocationState::InvalidCoordinates;
    }
    let Some(latitude) = coordinate(a.value(), mapping.encoding(), 90) else {
        return LocationState::InvalidCoordinates;
    };
    let Some(longitude) = coordinate(b.value(), mapping.encoding(), 180) else {
        return LocationState::InvalidCoordinates;
    };
    LocationState::Observed(ObservedLocation {
        latitude,
        longitude,
        quality,
        freshness: freshness(lat.event_at(), at),
        latitude_change: lat,
        longitude_change: lon,
    })
}
fn coordinate(value: &PropertyValue, encoding: CoordinateEncoding, maximum: i32) -> Option<String> {
    let result = match (encoding, value) {
        (CoordinateEncoding::E7, PropertyValue::Integer(n)) => {
            if !(-i64::from(maximum) * 10_000_000..=i64::from(maximum) * 10_000_000).contains(n) {
                return None;
            }
            format!(
                "{}{}.{:07}",
                if *n < 0 { "-" } else { "" },
                n.abs() / 10_000_000,
                n.abs() % 10_000_000
            )
        }
        (CoordinateEncoding::Degrees, PropertyValue::Integer(n))
            if (-i64::from(maximum)..=i64::from(maximum)).contains(n) =>
        {
            n.to_string()
        }
        (CoordinateEncoding::Degrees, PropertyValue::Decimal(n))
            if n >= -maximum && n <= maximum =>
        {
            n.normalized().to_string()
        }
        _ => return None,
    };
    (result.len() <= 128).then_some(result)
}
#[cfg(test)]
mod tests;
