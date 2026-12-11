use super::*;
use fleetiq_domain::{
    AssetId, AssetName, AssetTypeId, AssetTypeRef, DefinitionVersion, DeviceEndpointId,
    PropertyDefinitionId, PropertyDefinitionRef, RecordRevision, SignalBindingId, SignalSource,
    SignalTarget, SourceSignalId, TenantId,
};
use fleetiq_semantics::{AssetPropertyChangeId, ResolutionContext};
use fleetiq_telemetry::{
    AcceptedMessageId, DecodedMeasurement, DecodedObservation, DecodedObservationId,
    ObservationTimes, ProtocolPackageId, ProtocolPackageRef, ProtocolPackageVersion,
};
fn property(id: &str) -> PropertyDefinitionRef {
    PropertyDefinitionRef::new(
        PropertyDefinitionId::new(id).unwrap(),
        DefinitionVersion::new(1).unwrap(),
    )
}
fn e7(value: i64, quality: ObservationQuality) -> DecodedMeasurement {
    DecodedMeasurement::new(PropertyValue::Integer(value), None, quality).unwrap()
}

fn degrees(value: &str, unit: &str) -> DecodedMeasurement {
    DecodedMeasurement::new(
        PropertyValue::Decimal(value.parse().unwrap()),
        Some(UnitId::new(unit).unwrap()),
        ObservationQuality::Good,
    )
    .unwrap()
}

fn change(
    axis: &str,
    measurement: DecodedMeasurement,
    time: Option<i64>,
    message: &str,
    endpoint: &str,
) -> StoredPropertyChange {
    let source = DecodedObservationId::new(
        AcceptedMessageId::new(message).unwrap(),
        ProtocolPackageRef::new(
            ProtocolPackageId::new("test.protocol").unwrap(),
            ProtocolPackageVersion::new("1").unwrap(),
        ),
        u32::from(axis == "longitude"),
    );
    let basis = if time.is_some() {
        EventTimeBasis::DeviceRecorded
    } else {
        EventTimeBasis::ReceivedAt
    };
    let id = AssetPropertyChangeId::from_parts(
        source.clone(),
        SignalBindingId::new(format!("bind-{axis}")).unwrap(),
        RecordRevision::new(1).unwrap(),
        basis,
    );
    let observation = DecodedObservation::new(
        source,
        TenantId::new("tenant-a").unwrap(),
        SignalSource::new(
            AssetId::new("device").unwrap(),
            DeviceEndpointId::new(endpoint).unwrap(),
            SourceSignalId::new(axis).unwrap(),
        ),
        measurement,
        ObservationTimes::new(time.map(UnixTimeMillis::new), UnixTimeMillis::new(2000)),
    );
    StoredPropertyChange::new(
        id,
        observation,
        SignalTarget::new(AssetId::new("asset-a").unwrap(), property(axis)),
        UnixTimeMillis::new(time.unwrap_or(2000)),
        ResolutionContext::new(UnixTimeMillis::new(1000), UnixTimeMillis::new(2000)),
    )
    .unwrap()
}
fn fixture_with_axes(
    encoding: CoordinateEncoding,
    latitude: DecodedMeasurement,
    longitude: DecodedMeasurement,
) -> (FleetAsset, LocationMapping) {
    (
        FleetAsset {
            id: AssetId::new("asset-a").unwrap(),
            name: AssetName::new("Asset").unwrap(),
            asset_type: AssetTypeRef::new(
                AssetTypeId::new("equipment").unwrap(),
                DefinitionVersion::new(1).unwrap(),
            ),
            mapped: true,
            ambiguous: false,
            latitude: Some(change("latitude", latitude, Some(1000), "message", "main")),
            longitude: Some(change(
                "longitude",
                longitude,
                Some(1000),
                "message",
                "main",
            )),
        },
        LocationMapping::new(property("latitude"), property("longitude"), encoding).unwrap(),
    )
}

fn fixture() -> (FleetAsset, LocationMapping) {
    fixture_with_axes(
        CoordinateEncoding::E7,
        e7(512_345_678, ObservationQuality::Good),
        e7(-123_456_789, ObservationQuality::Uncertain),
    )
}

#[test]
fn exact_e7_preserves_quality_and_provenance_independently_of_age() {
    let (asset, mapping) = fixture();
    for (now, expected) in [
        (1000, Freshness::Fresh),
        (31001, Freshness::Stale),
        (999, Freshness::Future),
    ] {
        let LocationState::Observed(point) =
            classify_location(&asset, &mapping, true, UnixTimeMillis::new(now))
        else {
            panic!("expected coherent point")
        };
        assert_eq!(point.latitude(), "51.2345678");
        assert_eq!(point.longitude(), "-12.3456789");
        assert_eq!(point.quality(), ObservedLocationQuality::Uncertain);
        assert_eq!(point.freshness(), expected);
        assert!(std::ptr::eq(
            point.latitude_change(),
            asset.latitude.as_ref().unwrap(),
        ));
        assert!(std::ptr::eq(
            point.longitude_change(),
            asset.longitude.as_ref().unwrap(),
        ));
    }
}
#[test]
fn missing_mapping_and_current_evidence_are_distinct() {
    let (mut asset, mapping) = fixture();
    asset.latitude = None;
    assert_eq!(
        classify_location(&asset, &mapping, false, UnixTimeMillis::new(0)),
        LocationState::IncompatibleMapping
    );
    assert_eq!(
        classify_location(&asset, &mapping, true, UnixTimeMillis::new(0)),
        LocationState::Missing
    );
    asset.mapped = false;
    assert_eq!(
        classify_location(&asset, &mapping, false, UnixTimeMillis::new(0)),
        LocationState::Unmapped
    );
}
#[test]
fn mismatched_sources_receipt_time_and_ambiguous_groups_do_not_make_a_fix() {
    for (time, message, endpoint, ambiguous) in [
        (Some(1001), "message", "main", false),
        (Some(1000), "another", "main", false),
        (Some(1000), "message", "alternate", false),
        (None, "message", "main", false),
        (Some(1000), "message", "main", true),
    ] {
        let (mut asset, mapping) = fixture();
        asset.ambiguous = ambiguous;
        asset.longitude = Some(change(
            "longitude",
            e7(1, ObservationQuality::Good),
            time,
            message,
            endpoint,
        ));
        assert_eq!(
            classify_location(&asset, &mapping, true, UnixTimeMillis::new(2000)),
            LocationState::Incoherent
        );
    }
}
#[test]
fn incoherence_precedes_invalid_quality_and_invalid_quality_precedes_coordinates() {
    let (mut asset, mapping) = fixture_with_axes(
        CoordinateEncoding::E7,
        e7(900_000_001, ObservationQuality::Invalid),
        e7(0, ObservationQuality::Good),
    );
    let at = UnixTimeMillis::new(2000);
    asset.ambiguous = true;
    assert_eq!(
        classify_location(&asset, &mapping, true, at),
        LocationState::Incoherent
    );
    asset.ambiguous = false;
    assert_eq!(
        classify_location(&asset, &mapping, true, at),
        LocationState::InvalidQuality
    );
    asset.latitude = Some(change(
        "latitude",
        e7(900_000_001, ObservationQuality::Good),
        Some(1000),
        "message",
        "main",
    ));
    assert_eq!(
        classify_location(&asset, &mapping, true, at),
        LocationState::InvalidCoordinates
    );
}

#[test]
fn exact_degree_output_respects_geographic_limits_without_rounding() {
    let at = UnixTimeMillis::new(2000);
    for (latitude, longitude, expected) in [
        (
            "89.9999999999999999999999",
            "-179.9999999999999999999999",
            ("89.9999999999999999999999", "-179.9999999999999999999999"),
        ),
        ("90.000", "-180.000", ("90", "-180")),
    ] {
        let (asset, mapping) = fixture_with_axes(
            CoordinateEncoding::Degrees,
            degrees(latitude, "deg"),
            degrees(longitude, "deg"),
        );
        let LocationState::Observed(point) = classify_location(&asset, &mapping, true, at) else {
            panic!("expected coherent point");
        };
        assert_eq!((point.latitude(), point.longitude()), expected);
        assert_eq!(point.quality(), ObservedLocationQuality::Good);
    }
    for (latitude, longitude) in [
        ("90.0000000000000000000001", "0"),
        ("-90.0000000000000000000001", "0"),
        ("0", "180.0000000000000000000001"),
        ("0", "-180.0000000000000000000001"),
    ] {
        let (asset, mapping) = fixture_with_axes(
            CoordinateEncoding::Degrees,
            degrees(latitude, "deg"),
            degrees(longitude, "deg"),
        );
        assert_eq!(
            classify_location(&asset, &mapping, true, at),
            LocationState::InvalidCoordinates
        );
    }
}

#[test]
fn e7_accepts_geographic_limits_and_rejects_out_of_range_integers() {
    let at = UnixTimeMillis::new(2000);
    let (mut asset, mapping) = fixture_with_axes(
        CoordinateEncoding::E7,
        e7(900_000_000, ObservationQuality::Good),
        e7(-1_800_000_000, ObservationQuality::Good),
    );
    let LocationState::Observed(point) = classify_location(&asset, &mapping, true, at) else {
        panic!("expected coherent point");
    };
    assert_eq!(
        (point.latitude(), point.longitude()),
        ("90.0000000", "-180.0000000")
    );
    asset.latitude = Some(change(
        "latitude",
        e7(i64::MIN, ObservationQuality::Good),
        Some(1000),
        "message",
        "main",
    ));
    assert_eq!(
        classify_location(&asset, &mapping, true, at),
        LocationState::InvalidCoordinates
    );
}

#[test]
fn source_units_must_match_the_selected_encoding_on_both_axes() {
    let at = UnixTimeMillis::new(2000);
    for (latitude, longitude) in [("deg", "rad"), ("rad", "deg")] {
        let (asset, mapping) = fixture_with_axes(
            CoordinateEncoding::Degrees,
            degrees("51", latitude),
            degrees("-12", longitude),
        );
        assert_eq!(
            classify_location(&asset, &mapping, true, at),
            LocationState::InvalidCoordinates
        );
    }
    let degrees_in_e7 = DecodedMeasurement::new(
        PropertyValue::Integer(50),
        Some(UnitId::new("deg").unwrap()),
        ObservationQuality::Good,
    )
    .unwrap();
    let (asset, mapping) = fixture_with_axes(
        CoordinateEncoding::E7,
        e7(100, ObservationQuality::Good),
        degrees_in_e7,
    );
    assert_eq!(
        classify_location(&asset, &mapping, true, at),
        LocationState::InvalidCoordinates
    );
}

#[test]
fn exact_degree_output_limit_includes_128_bytes() {
    let at = UnixTimeMillis::new(2000);
    let limit = format!("1.{}", "2".repeat(126));
    let (mut asset, mapping) = fixture_with_axes(
        CoordinateEncoding::Degrees,
        degrees(&limit, "deg"),
        degrees("0", "deg"),
    );
    let LocationState::Observed(point) = classify_location(&asset, &mapping, true, at) else {
        panic!("expected a 128-byte coordinate");
    };
    assert_eq!(point.latitude(), limit);
    asset.longitude = Some(change(
        "longitude",
        degrees(&format!("{limit}2"), "deg"),
        Some(1000),
        "message",
        "main",
    ));
    assert_eq!(
        classify_location(&asset, &mapping, true, at),
        LocationState::InvalidCoordinates
    );
}
#[test]
fn query_limits_and_distinct_axis_identity_are_enforced() {
    use crate::FleetQuery;
    let (_, mapping) = fixture();
    assert!(FleetQuery::new(mapping.clone(), 0, None).is_err());
    assert!(FleetQuery::new(mapping.clone(), 101, None).is_err());
    assert!(FleetQuery::new(mapping, 100, None).is_ok());
    assert!(
        LocationMapping::new(
            property("latitude"),
            property("latitude"),
            CoordinateEncoding::E7
        )
        .is_err()
    );
}
