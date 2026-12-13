//! Verifies the public telemetry value contract.

use std::error::Error;

use fleetiq_domain::{
    AssetId, DeviceEndpointId, IdentifierError, SourceSignalId, TenantId, UnitId, UnixTimeMillis,
};
use fleetiq_telemetry::{
    AcceptedMessage, AcceptedMessageId, AcceptedPayload, DecodedMeasurement, DecodedObservation,
    DecodedValue, ObservationQuality, PipelineIdentifierError, ProtocolPackageId,
    ProtocolPackageRef, ProtocolPackageVersion,
};

fn accepted_message(received_at: UnixTimeMillis) -> Result<AcceptedMessage, Box<dyn Error>> {
    Ok(AcceptedMessage::new(
        AcceptedMessageId::new("message-1")?,
        TenantId::new("tenant-a")?,
        AssetId::new("gateway-1")?,
        ProtocolPackageRef::new(
            ProtocolPackageId::new("example.binary")?,
            ProtocolPackageVersion::new("1")?,
        ),
        received_at,
        AcceptedPayload::new([1, 2, 3]),
    ))
}

fn observation_from_measurement(
    message: &AcceptedMessage,
    measurement: DecodedMeasurement,
) -> Result<DecodedObservation, IdentifierError> {
    Ok(DecodedObservation::from_accepted_message(
        message,
        0,
        DeviceEndpointId::new("onboard")?,
        SourceSignalId::new("sample")?,
        measurement,
        None,
    ))
}

#[test]
fn accepted_payload_preserves_opaque_bytes_across_ownership_transfers() {
    let wire = b"private-wire-data";
    let boxed = Box::<[u8]>::from(wire.as_slice());
    let address = boxed.as_ptr();
    let payload: AcceptedPayload = boxed.into();
    assert_eq!(payload.as_bytes().as_ptr(), address);
    assert_eq!(payload, AcceptedPayload::new(wire.as_slice()));
    assert_eq!(payload, AcceptedPayload::new(wire.to_vec()));
    assert_ne!(
        payload,
        AcceptedPayload::new(b"PRIVATE-WIRE-DATA".as_slice())
    );
    assert_eq!(format!("{payload:?}"), "AcceptedPayload { len: 17, .. }");

    let shared = payload.clone().into_bytes();
    assert_eq!(shared.as_ref(), wire);
    assert_ne!(shared.as_ptr(), address);
    assert_eq!(payload.as_bytes().as_ptr(), address);

    let unique = payload.into_bytes();
    assert_eq!(unique.as_ref(), wire);
    assert_eq!(unique.as_ptr(), address);
}

#[test]
fn debug_omits_readings_and_source_units_while_accessors_preserve_them()
-> Result<(), Box<dyn Error>> {
    let message = accepted_message(UnixTimeMillis::new(1_200))?;
    let quality = ObservationQuality::Uncertain;
    let text_reading = "synthetic-text-reading";
    let unit_name = "synthetic-source-unit";
    let cases = [
        (DecodedValue::Text(text_reading.to_owned()), None, "Text"),
        (
            DecodedValue::Integer(987_654_321),
            Some(UnitId::new(unit_name)?),
            "Integer",
        ),
    ];

    for (value, unit, kind) in cases {
        let measurement = DecodedMeasurement::new(value.clone(), unit.clone(), quality)?;
        let observation = observation_from_measurement(&message, measurement.clone())?;

        for formatted in [
            format!("{measurement:?}"),
            format!("{measurement:#?}"),
            format!("{observation:?}"),
            format!("{observation:#?}"),
        ] {
            for sentinel in [text_reading, "987654321", unit_name] {
                assert!(
                    !formatted.contains(sentinel),
                    "Debug exposed a reading or source unit"
                );
            }
            assert!(formatted.contains(kind));
            assert!(formatted.contains("Uncertain"));
        }

        assert_eq!(measurement.value(), &value);
        assert_eq!(measurement.source_unit(), unit.as_ref());
        assert_eq!(measurement.quality(), quality);
        assert_eq!(observation.value(), &value);
        assert_eq!(observation.source_unit(), unit.as_ref());
        assert_eq!(observation.quality(), quality);
    }

    Ok(())
}

#[test]
fn pipeline_identifiers_validate_construction_and_parsing_by_unicode_scalar_count()
-> Result<(), PipelineIdentifierError> {
    assert_eq!(
        AcceptedMessageId::new(""),
        Err(PipelineIdentifierError::Empty)
    );
    assert_eq!(
        " \u{2003}".parse::<ProtocolPackageVersion>(),
        Err(PipelineIdentifierError::Empty)
    );

    for scalar in ["a", "é"] {
        let maximum = scalar.repeat(128);
        let at_limit = ProtocolPackageId::new(maximum.as_str())?;
        assert_eq!(at_limit.as_str(), maximum);
        assert_eq!(maximum.parse::<ProtocolPackageId>(), Ok(at_limit));

        let over_limit = scalar.repeat(129);
        let too_long = PipelineIdentifierError::TooLong {
            maximum: 128,
            actual: 129,
        };
        assert_eq!(
            ProtocolPackageId::new(over_limit.as_str()),
            Err(too_long.clone())
        );
        assert_eq!(over_limit.parse::<ProtocolPackageId>(), Err(too_long));
    }

    Ok(())
}

#[test]
fn observation_preserves_host_receipt_time_when_device_time_is_unknown()
-> Result<(), Box<dyn Error>> {
    let received_at = UnixTimeMillis::new(1_200);
    let message = accepted_message(received_at)?;
    let measurement =
        DecodedMeasurement::new(DecodedValue::Boolean(true), None, ObservationQuality::Good)?;

    let observation = observation_from_measurement(&message, measurement)?;

    assert_eq!(observation.device_recorded_at(), None);
    assert_eq!(observation.received_at(), received_at);
    Ok(())
}
