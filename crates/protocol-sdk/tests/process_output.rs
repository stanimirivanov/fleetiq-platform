//! Public SDK conversion and redaction contract.
#![cfg(test)]

use fleetiq_protocol_sdk::{
    DecodedMeasurement, DecodedOutput, DecodedValue, DeviceEndpointId, ObservationQuality,
    SourceSignalId, UnitId, UnixTimeMillis, replay_wire::ReplayOutput,
};

fn output(value: DecodedValue, unit: Option<&str>, quality: ObservationQuality) -> DecodedOutput {
    DecodedOutput::new(
        DeviceEndpointId::new("engine.primary").unwrap(),
        SourceSignalId::new("measurement.private").unwrap(),
        DecodedMeasurement::new(value, unit.map(|unit| UnitId::new(unit).unwrap()), quality)
            .unwrap(),
        Some(UnixTimeMillis::new(987_654_321)),
    )
}

#[test]
fn native_and_wire_debug_redact_package_readings() {
    for (value, unit, reading) in [
        (DecodedValue::Boolean(true), None, "true"),
        (
            DecodedValue::Integer(123_456_789),
            Some("unit.private"),
            "123456789",
        ),
        (
            DecodedValue::Decimal("0.831".parse().unwrap()),
            Some("unit.private"),
            "831",
        ),
        (
            DecodedValue::Text("private-reading".into()),
            None,
            "private-reading",
        ),
    ] {
        let native = output(value, unit, ObservationQuality::Uncertain);
        let wire = ReplayOutput::try_from_output(&native).unwrap();
        for debug in [format!("{native:#?}"), format!("{wire:#?}")] {
            assert!(debug.contains("<redacted>"));
            for secret in [
                "engine.primary",
                "measurement.private",
                "unit.private",
                "987654321",
                "Uncertain",
                reading,
            ] {
                assert!(!debug.contains(secret), "Debug exposed {secret}");
            }
        }
    }
}

#[test]
fn every_native_value_round_trips_with_stable_private_json() {
    use serde_json::json;

    for (value, unit, quality, expected_value, quality_name) in [
        (
            DecodedValue::Boolean(true),
            None,
            ObservationQuality::Good,
            r#"{"Boolean":true}"#,
            "good",
        ),
        (
            DecodedValue::Integer(i64::MAX),
            Some("speed"),
            ObservationQuality::Uncertain,
            r#"{"Integer":9223372036854775807}"#,
            "uncertain",
        ),
        (
            DecodedValue::Decimal("0.1250".parse().unwrap()),
            Some("celsius"),
            ObservationQuality::Invalid,
            r#"{"Decimal":"0.1250"}"#,
            "invalid",
        ),
        (
            DecodedValue::Text("sample".into()),
            None,
            ObservationQuality::Good,
            r#"{"Text":"sample"}"#,
            "good",
        ),
    ] {
        let native = output(value, unit, quality);
        let wire = ReplayOutput::try_from_output(&native).unwrap();
        let encoded = serde_json::to_string(&wire).unwrap();
        assert_eq!(
            encoded,
            format!(
                r#"{{"endpoint":"engine.primary","signal":"measurement.private","value":{expected_value},"unit":{},"time":987654321,"quality":"{quality_name}"}}"#,
                json!(unit),
            ),
        );
        let wire: ReplayOutput = serde_json::from_str(&encoded).unwrap();
        assert_eq!(wire.into_output().unwrap(), native);
    }
}

#[test]
fn native_conversion_enforces_text_bytes_and_decimal_bytes_and_scale() {
    let boundary_text = "é".repeat(4096);
    let decimal_digits = "9".repeat(256);
    for value in [
        DecodedValue::Text(boundary_text.clone()),
        DecodedValue::Decimal(decimal_digits.parse().unwrap()),
        DecodedValue::Decimal(format!("-{}", "9".repeat(255)).parse().unwrap()),
        DecodedValue::Decimal("1e-128".parse().unwrap()),
        DecodedValue::Decimal("1e128".parse().unwrap()),
    ] {
        let native = output(value, None, ObservationQuality::Good);
        let wire = ReplayOutput::try_from_output(&native).unwrap();
        assert_eq!(wire.into_output().unwrap(), native);
    }
    for value in [
        DecodedValue::Text(format!("{boundary_text}x")),
        DecodedValue::Decimal(format!("{decimal_digits}9").parse().unwrap()),
        DecodedValue::Decimal(format!("1{}", "0".repeat(256)).parse().unwrap()),
        DecodedValue::Decimal(format!("-{decimal_digits}").parse().unwrap()),
        DecodedValue::Decimal("1e-129".parse().unwrap()),
        DecodedValue::Decimal("1e129".parse().unwrap()),
    ] {
        let native = output(value, None, ObservationQuality::Good);
        assert!(ReplayOutput::try_from_output(&native).is_err());
    }
}

#[test]
fn native_decimal_zero_keeps_its_canonical_wire_value() {
    for decimal in ["0e-129", "0e129"] {
        let native = output(
            DecodedValue::Decimal(decimal.parse().unwrap()),
            None,
            ObservationQuality::Good,
        );
        let wire = ReplayOutput::try_from_output(&native).unwrap();
        let mut encoded = serde_json::to_value(wire).unwrap();
        assert_eq!(encoded["value"], serde_json::json!({"Decimal": "0"}));
        let wire: ReplayOutput = serde_json::from_value(encoded.clone()).unwrap();
        assert_eq!(wire.into_output().unwrap(), native);

        encoded["value"]["Decimal"] = serde_json::json!(decimal);
        let wire: ReplayOutput = serde_json::from_value(encoded).unwrap();
        assert!(wire.into_output().is_err());
    }
}

#[test]
fn parent_revalidates_serialized_readings_and_metadata() {
    use serde_json::{Value, json};

    let valid = json!({
        "endpoint": "main", "signal": "sample", "value": {"Integer": 42},
        "unit": null, "time": null, "quality": "good",
    });
    let wire: ReplayOutput = serde_json::from_value(valid.clone()).unwrap();
    let decoded = wire.into_output().unwrap();
    assert_eq!(decoded.value(), &DecodedValue::Integer(42));
    assert_eq!(decoded.device_recorded_at(), None);
    assert_eq!(decoded.source_unit(), None);

    for (field, invalid) in [
        ("endpoint", json!("")),
        ("signal", json!(" sample ")),
        ("quality", json!("unknown")),
        ("unit", json!("")),
        ("value", json!({"Text": format!("{}x", "é".repeat(4096))})),
        ("value", json!({"Decimal": "9".repeat(257)})),
        ("value", json!({"Decimal": "1e-129"})),
        ("value", json!({"Decimal": "1e129"})),
        ("value", json!({"Decimal": "not-a-number"})),
    ] {
        let mut malformed = valid.clone();
        malformed[field] = invalid;
        let wire: ReplayOutput = serde_json::from_value(malformed).unwrap();
        let error = wire.into_output().unwrap_err();
        assert_eq!(error.to_string(), "invalid bounded replay output");
    }

    for value in [json!({"Boolean": true}), json!({"Text": "sample"})] {
        let mut malformed = valid.clone();
        malformed["value"] = value;
        malformed["unit"] = json!("celsius");
        let wire: ReplayOutput = serde_json::from_value(malformed).unwrap();
        assert!(wire.into_output().is_err());
    }

    for value in [json!({"Unsigned": 42}), Value::Null] {
        let mut malformed = valid.clone();
        malformed["value"] = value;
        assert!(serde_json::from_value::<ReplayOutput>(malformed).is_err());
    }
    let mut unknown_field = valid;
    unknown_field["extra"] = json!(true);
    assert!(serde_json::from_value::<ReplayOutput>(unknown_field).is_err());
}
