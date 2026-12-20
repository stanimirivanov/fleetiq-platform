//! Pairing and precedence at the public fleet location boundary.
#![cfg(test)]

#[path = "../../domain/tests/property_support/mod.rs"]
mod property_support;

use fleetiq_domain::{
    AssetId, AssetName, AssetTypeId, AssetTypeRef, DefinitionVersion, DeviceEndpointId,
    PropertyDefinitionId, PropertyDefinitionRef, PropertyValue, RecordRevision, SignalBindingId,
    SignalSource, SignalTarget, SourceSignalId, TenantId, UnitId, UnixTimeMillis,
};
use fleetiq_history::StoredPropertyChange;
use fleetiq_projection::{
    CoordinateEncoding, FleetAsset, LocationMapping, LocationState, ObservedLocationQuality,
    classify_location,
};
use fleetiq_semantics::{AssetPropertyChangeId, EventTimeBasis, ResolutionContext};
use fleetiq_telemetry::{
    AcceptedMessageId, DecodedMeasurement, DecodedObservation, DecodedObservationId,
    ObservationQuality::{self, Good, Invalid, Uncertain},
    ObservationTimes, ProtocolPackageId, ProtocolPackageRef, ProtocolPackageVersion,
};
use hegel::{TestCase, generators as gs};
use property_support::settings;

#[derive(Clone, Copy, Debug)]
enum Format {
    E7,
    Integer,
    Decimal,
}

impl Format {
    fn draw(tc: &TestCase) -> Self {
        let format = tc.draw(gs::sampled_from(vec![
            Self::E7,
            Self::Integer,
            Self::Decimal,
        ]));
        tc.event(format!("format = {format:?}"));
        format
    }

    fn encoding(self) -> CoordinateEncoding {
        match self {
            Self::E7 => CoordinateEncoding::E7,
            Self::Integer | Self::Decimal => CoordinateEncoding::Degrees,
        }
    }

    // Write the expected text first. Pack its digits for E7 or add redundant
    // decimal zeros for degrees, without formatting a production coordinate.
    fn coordinate(self, tc: &TestCase, limit: i64) -> String {
        let whole = tc.draw(gs::integers::<i64>().min_value(1).max_value(limit - 1));
        let sign = if tc.draw(gs::booleans()) { "-" } else { "" };
        let digits = tc.draw(gs::integers::<u32>().max_value(9_999_999));
        if tc.draw(gs::booleans()) {
            return match self {
                Self::E7 => format!("{sign}{limit}.0000000"),
                Self::Integer | Self::Decimal => format!("{sign}{limit}"),
            };
        }
        match self {
            Self::E7 if tc.draw(gs::booleans()) => format!("{sign}0.{:07}", digits.max(1)),
            Self::E7 => format!("{sign}{whole}.{digits:07}"),
            Self::Integer => format!("{sign}{whole}"),
            Self::Decimal => format!("{sign}{whole}.{digits:07}00000000001"),
        }
    }

    fn measurement(self, text: &str, quality: ObservationQuality) -> DecodedMeasurement {
        let value = match self {
            Self::E7 => PropertyValue::Integer(text.replace('.', "").parse().unwrap()),
            Self::Integer => PropertyValue::Integer(text.parse().unwrap()),
            Self::Decimal => {
                let suffix = if text.contains('.') { "00" } else { ".00" };
                PropertyValue::Decimal(format!("{text}{suffix}").parse().unwrap())
            }
        };
        let unit =
            (self.encoding() == CoordinateEncoding::Degrees).then(|| UnitId::new("deg").unwrap());
        DecodedMeasurement::new(value, unit, quality).unwrap()
    }
}

fn property(name: &str, version: u32) -> PropertyDefinitionRef {
    PropertyDefinitionRef::new(
        PropertyDefinitionId::new(name).unwrap(),
        DefinitionVersion::new(version).unwrap(),
    )
}

#[derive(Clone, Copy, Debug)]
struct Evidence {
    tenant: &'static str,
    device: &'static str,
    endpoint: &'static str,
    message: &'static str,
    decoder: &'static str,
    output: u32,
    signal: &'static str,
    asset: &'static str,
    property: &'static str,
    version: u32,
    recorded: i64,
    basis: EventTimeBasis,
}

impl Evidence {
    fn change(self, binding: &str, measurement: DecodedMeasurement) -> StoredPropertyChange {
        let source = DecodedObservationId::new(
            AcceptedMessageId::new(self.message).unwrap(),
            ProtocolPackageRef::new(
                ProtocolPackageId::new("test.protocol").unwrap(),
                ProtocolPackageVersion::new(self.decoder).unwrap(),
            ),
            self.output,
        );
        let id = AssetPropertyChangeId::from_parts(
            source.clone(),
            SignalBindingId::new(binding).unwrap(),
            RecordRevision::new(1).unwrap(),
            self.basis,
        );
        let recorded = UnixTimeMillis::new(self.recorded);
        let received = UnixTimeMillis::new(1000);
        let observation = DecodedObservation::new(
            source,
            TenantId::new(self.tenant).unwrap(),
            SignalSource::new(
                AssetId::new(self.device).unwrap(),
                DeviceEndpointId::new(self.endpoint).unwrap(),
                SourceSignalId::new(self.signal).unwrap(),
            ),
            measurement,
            ObservationTimes::new(Some(recorded), received),
        );
        StoredPropertyChange::new(
            id,
            observation,
            SignalTarget::new(
                AssetId::new(self.asset).unwrap(),
                property(self.property, self.version),
            ),
            recorded,
            ResolutionContext::new(received, received),
        )
        .unwrap()
    }
}

fn coherent_pair(tc: &TestCase) -> [Evidence; 2] {
    let output = tc.draw(gs::integers::<u32>().max_value(100));
    let latitude = Evidence {
        tenant: "tenant",
        device: "device",
        endpoint: "main",
        message: "message",
        decoder: "1",
        output,
        signal: "north",
        asset: "asset",
        property: "latitude",
        version: 1,
        recorded: 1000,
        basis: EventTimeBasis::DeviceRecorded,
    };
    [
        latitude,
        Evidence {
            output: output + 1,
            signal: "east",
            property: "longitude",
            ..latitude
        },
    ]
}

fn fixture(
    format: Format,
    [lat, lon]: [Evidence; 2],
    coordinates: [&str; 2],
    quality: [ObservationQuality; 2],
) -> (FleetAsset, LocationMapping) {
    let asset = FleetAsset {
        id: AssetId::new("asset").unwrap(),
        name: AssetName::new("Asset").unwrap(),
        asset_type: AssetTypeRef::new(
            AssetTypeId::new("equipment").unwrap(),
            DefinitionVersion::new(1).unwrap(),
        ),
        mapped: true,
        ambiguous: false,
        latitude: Some(lat.change(
            "bind-latitude",
            format.measurement(coordinates[0], quality[0]),
        )),
        longitude: Some(lon.change(
            "bind-longitude",
            format.measurement(coordinates[1], quality[1]),
        )),
    };
    let mapping = LocationMapping::new(
        property("latitude", 1),
        property("longitude", 1),
        format.encoding(),
    )
    .unwrap();
    (asset, mapping)
}

/// A valid point can lose precision, swap its sources or promote uncertain
/// quality. Draw signed coordinate text and two usable qualities. Check the
/// borrowed changes by identity and both forms of the output against the
/// original text. E7 inputs 12345678 and -20000000 with uncertain longitude
/// must yield an uncertain ("1.2345678", "-2.0000000") in that order.
#[hegel::test(settings())]
fn coherent_points_retain_exact_coordinates_quality_and_sources(tc: TestCase) {
    let format = Format::draw(&tc);
    let pair = coherent_pair(&tc);
    let coordinates = [format.coordinate(&tc, 90), format.coordinate(&tc, 180)];
    let quality = [(); 2].map(|()| tc.draw(gs::sampled_from(vec![Good, Uncertain])));
    tc.event(format!("quality = {quality:?}"));
    if matches!(format, Format::E7) {
        tc.event(format!(
            "negative subdegree = {}",
            coordinates.iter().any(|s| s.starts_with("-0."))
        ));
    }
    tc.note(&format!("{format:?} {pair:?} {coordinates:?} {quality:?}"));
    let (asset, mapping) = fixture(
        format,
        pair,
        coordinates.each_ref().map(String::as_str),
        quality,
    );
    let result = classify_location(&asset, &mapping, true, UnixTimeMillis::new(1000));
    let LocationState::Observed(point) = result else {
        panic!("expected observed, got {result:?}")
    };
    assert_eq!(point.latitude(), coordinates[0]);
    assert_eq!(point.longitude(), coordinates[1]);
    assert!(std::ptr::eq(
        point.latitude_change(),
        asset.latitude.as_ref().unwrap()
    ));
    assert!(std::ptr::eq(
        point.longitude_change(),
        asset.longitude.as_ref().unwrap()
    ));
    assert_eq!(
        point.quality(),
        if quality.contains(&Uncertain) {
            ObservedLocationQuality::Uncertain
        } else {
            ObservedLocationQuality::Good
        }
    );
    assert_eq!(point.into_coordinates(), coordinates.into());
}

#[derive(Clone, Copy, Debug)]
enum Mismatch {
    Tenant,
    Device,
    Endpoint,
    Message,
    DecoderVersion,
    Output,
    Signal,
    Asset,
    Property,
    PropertyVersion,
    DeviceTime,
    ReceiptBasis,
    Ambiguous,
}

impl Mismatch {
    fn apply(self, pair: &mut [Evidence; 2], axis: usize) {
        let other = pair[1 - axis];
        let changed = &mut pair[axis];
        match self {
            Self::Tenant => changed.tenant = "another",
            Self::Device => changed.device = "another",
            Self::Endpoint => changed.endpoint = "another",
            Self::Message => changed.message = "another",
            Self::DecoderVersion => changed.decoder = "2",
            Self::Output => changed.output = other.output,
            Self::Signal => changed.signal = other.signal,
            Self::Asset => changed.asset = "another",
            Self::Property => changed.property = "another",
            Self::PropertyVersion => changed.version = 2,
            Self::DeviceTime => changed.recorded += 1,
            // Receipt and recording instants coincide to isolate the basis.
            Self::ReceiptBasis => changed.basis = EventTimeBasis::ReceivedAt,
            Self::Ambiguous => (),
        }
    }
}

/// A missing guard can combine different messages or reuse one output.
/// A later failure can also mask that defect. Draw the affected axes
/// independently and cross every single mismatch with and without invalid
/// quality and an out-of-range value. The construction tags alone determine
/// the public state. For signals north/east sharing output 3, invalid north
/// and longitude 181 degrees, expect `Incoherent`. Repair only the output for
/// `InvalidQuality`, then only the quality for `InvalidCoordinates`.
#[hegel::test(settings())]
fn incoherence_precedes_invalid_quality_then_coordinate_limits(tc: TestCase) {
    use Mismatch::*;
    let format = Format::draw(&tc);
    let pair = coherent_pair(&tc);
    let [axis, quality_axis, limit_axis] = [(); 3].map(|()| usize::from(tc.draw(gs::booleans())));
    let sign = if tc.draw(gs::booleans()) { "-" } else { "" };
    let limit = [90, 180][limit_axis];
    let outside = match format {
        Format::E7 => format!("{sign}{limit}.0000001"),
        Format::Integer => format!("{sign}{}", limit + 1),
        Format::Decimal => format!("{sign}{limit}.000000000000000001"),
    };
    let valid = [format.coordinate(&tc, 90), format.coordinate(&tc, 180)];
    tc.event(format!(
        "mismatch axis = {axis}, quality axis = {quality_axis}, limit axis = {limit_axis}"
    ));
    tc.note(&format!("{format:?} {pair:?} {valid:?} axis={axis} quality_axis={quality_axis} limit_axis={limit_axis} outside={outside}"));
    for mismatch in [
        Tenant,
        Device,
        Endpoint,
        Message,
        DecoderVersion,
        Output,
        Signal,
        Asset,
        Property,
        PropertyVersion,
        DeviceTime,
        ReceiptBasis,
        Ambiguous,
    ]
    .into_iter()
    .map(Some)
    .chain([None])
    {
        let mut evidence = pair;
        if let Some(tag) = mismatch {
            tag.apply(&mut evidence, axis);
        }
        for (invalid, beyond) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut quality = [Good; 2];
            if invalid {
                quality[quality_axis] = Invalid;
            }
            let mut coordinates = valid.each_ref().map(String::as_str);
            if beyond {
                coordinates[limit_axis] = &outside;
            }
            let (mut asset, mapping) = fixture(format, evidence, coordinates, quality);
            asset.ambiguous = matches!(mismatch, Some(Ambiguous));
            let actual = classify_location(&asset, &mapping, true, UnixTimeMillis::new(1000));
            let expected = match (mismatch, invalid, beyond) {
                (Some(_), _, _) => LocationState::Incoherent,
                (None, true, _) => LocationState::InvalidQuality,
                (None, false, true) => LocationState::InvalidCoordinates,
                (None, false, false) => {
                    assert!(matches!(actual, LocationState::Observed(_)), "{actual:?}");
                    continue;
                }
            };
            assert_eq!(actual, expected, "{mismatch:?} {quality:?} {coordinates:?}");
        }
    }
}
