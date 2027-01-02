use super::{Phase, Preflight, Value, bytes, preflight};
use fleetiq_protocol_host::record::{
    expected_packet,
    telemetry::{Item, RecordError},
};

fn items(data: &[u8]) -> Vec<Item<'_>> {
    let Preflight::Ready(checked) = preflight(data, Phase::Authorized) else {
        panic!()
    };
    checked.telemetry(&expected_packet(data).unwrap()).unwrap()
}

fn named(suite: &Value, name: &str) -> Vec<u8> {
    bytes(
        suite["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap(),
    )
}
#[test]
fn two_buses_preserve_source_identity_and_payload() {
    let base = vectors!("base.json");
    let case = base["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "two_buses")
        .unwrap();
    let data = bytes(case);
    let Preflight::Ready(checked) = preflight(&data, Phase::Authorized) else {
        panic!()
    };
    let proposal = fleetiq_protocol_host::record::expected_packet(&data).unwrap();
    let items = checked.telemetry(&proposal).unwrap();
    let item = &items[0];
    assert_eq!(item.body(), &data[14..94]);
    assert_eq!(item.identity().sequence, 42);
    let record = item.decode().unwrap();
    let [first, second] = record.samples.as_slice() else {
        panic!()
    };
    assert_eq!(
        (first.bus, first.slot, first.id, first.flags, first.observed),
        (0, 1, 0x301, 0, 500)
    );
    assert_eq!(
        first.payload,
        &[0x13, 0xf8, 0xfe, 0x57, 0xa2, 0x43, 0, 0xff]
    );
    assert_eq!(
        (
            second.bus,
            second.slot,
            second.id,
            second.flags,
            second.offset_ms
        ),
        (1, 2, 0x301, 0x53, 5)
    );
    assert_eq!(second.payload, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    assert_eq!(second.ordinal, 1);
}

#[test]
fn acquisition_is_matched_after_all_groups() {
    let suite = vectors!("acquisition.json");
    for case in suite["cases"].as_array().unwrap() {
        let data = bytes(case);
        if data[10] != 0x10 || case["expected"] == "close_no_receipt" {
            continue;
        }
        for (index, item) in items(&data).iter().enumerate() {
            let valid =
                case["expected"] != "quarantined" && !(case["expected"] == "mixed" && index == 1);
            assert_eq!(item.decode().is_ok(), valid, "{}", case["name"]);
        }
    }
    let data = named(&suite, "cross_order");
    let record = items(&data)[0].decode().unwrap();
    assert_eq!(record.samples[0].config_ref, Some(23));
    assert_eq!(record.samples[1].config_ref, Some(17));
}

#[test]
fn bounded_invalid_can_is_an_item_error() {
    let data = named(&vectors!("base.json"), "fd_length_nine");
    assert_eq!(items(&data)[0].decode().unwrap_err(), RecordError::Can);
}

#[test]
fn diagnostics_keep_bad_scalars_but_reject_malformed_entries() {
    use fleetiq_protocol_host::record::telemetry::Reading;
    let suite = vectors!("diagnostic.json");
    for (name, case) in suite["packets"].as_object().unwrap() {
        if case["expected"] == "close_without_receipt" {
            continue;
        }
        let data = bytes(case);
        for (index, item) in items(&data).iter().enumerate() {
            if (case["expected"] == "quarantined" && name != "changed_retry")
                || (case["expected"] == "mixed" && index == 1)
            {
                assert!(item.decode().is_err(), "{name}");
                continue;
            }
            let record = item.decode().unwrap();
            let Some(expected) = case["records"][index]["raw"].as_object() else {
                continue;
            };
            assert_eq!(record.io.len(), expected.len(), "{name}");
            for entry in record.io {
                let id = format!("0x{:04X}", entry.id);
                let actual = match entry.reading {
                    Reading::Value(value) => value.to_string(),
                    Reading::Opaque => "opaque".to_owned(),
                    Reading::Unusable => "unusable".to_owned(),
                };
                assert_eq!(actual, expected[&id], "{name} {id}");
            }
        }
    }
}

#[test]
fn position_and_unknown_extensions_survive() {
    let data = named(&vectors!("base.json"), "position_io");
    let record = items(&data)[0].decode().unwrap();
    let gps = record.gps.unwrap();
    assert_eq!(
        (gps.longitude, gps.latitude, gps.altitude_mm),
        (102_345_600, 501_234_500, Some(99000))
    );
    assert_eq!(record.optional, vec![(0x80, &[0xab, 0xcd][..])]);
}

#[test]
fn boundary_records_keep_absolute_capture_times_and_profile_zero() {
    let suite = vectors!("boundaries.json");
    let packet = |name: &str| {
        bytes(
            suite["packets"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["name"] == name)
                .unwrap(),
        )
    };
    let data = packet("fd_rebase");
    let records = items(&data);
    assert_eq!(records.len(), 2);
    let base = records[0].decode().unwrap().base_ms;
    let samples: Vec<_> = records
        .iter()
        .flat_map(|item| item.decode().unwrap().samples)
        .collect();
    assert_eq!(samples.len(), 13);
    for (delta, sample) in (0u64..).zip(samples) {
        assert_eq!(sample.capture_ms, base + delta);
        assert_eq!(sample.payload.len(), 64);
        assert_eq!(sample.config_ref, Some(17));
    }
    let data = packet("zero_io_id");
    let record = items(&data)[0].decode().unwrap();
    assert_eq!(record.io[0].id, 0);
    assert_eq!(record.io[0].raw, &[0]);
}
