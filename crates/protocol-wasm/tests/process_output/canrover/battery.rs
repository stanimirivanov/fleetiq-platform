//! Real admission, live execution and replay of the synthetic battery catalogue.
use super::{
    ADMISSION_BINARY, DECODE_BINARY, hex, live, replay_request, request, run_released_worker,
};
use serde_json::{Value, json};
use std::process::Command;

fn battery() -> Vec<u8> {
    super::super::build_profile(
        "fleetiq-canrover",
        "fleetiq_canrover.wasm",
        "target/battery-guest",
        &["--features", "battery-catalogue"],
    )
}

macro_rules! fixture {
    ($file:literal) => {
        include_str!(concat!(
            "../../../../../contracts/mqtt/canrover/v1/battery/",
            $file
        ))
    };
}

#[test]
fn isolated_battery_guest_replays_the_worked_example_without_effects() {
    let artifact = battery();
    let admission = run_released_worker(
        Command::new(ADMISSION_BINARY).arg("identity-v1"),
        artifact.clone(),
    );
    assert_eq!(admission.status.code(), Some(0));
    assert!(admission.stdout.is_empty() && admission.stderr.is_empty());
    let frame = hex(&json!(fixture!("tlm-battery-raw.hex").trim()));
    let input = request(&artifact, &frame);
    let response = live(&input);
    let outputs = &response["turn"]["outputs"];
    assert_eq!(outputs.as_array().unwrap().len(), 21);
    for (i, key, value, unit) in [
        (0, "battery.soc", "81", "%"),
        (1, "battery.voltage", "51.12", "V"),
        (2, "battery.current", "-42.5", "A"),
        (7, "battery.discharged_energy", "12345.6", "kW.h"),
    ] {
        assert_eq!(
            outputs[i],
            json!({
                "endpoint":"a1","signal":key,"value":{"Decimal":value},"unit":unit,
                "quality":"good",
                "time":if i == 7 {1_798_106_400_002_i64} else {1_798_106_400_000_i64}
            })
        );
    }
    assert_eq!(outputs[3]["value"], json!({"Integer":27}));
    assert_eq!(response["turn"]["consumed"], frame.len());
    assert!(response["turn"]["identity"].is_null());
    assert_eq!(response["turn"]["state"], json!([]));
    assert_eq!(response["turn"]["replies"], json!([]));
    let replay = run_released_worker(
        &mut Command::new(DECODE_BINARY),
        serde_json::to_vec(&replay_request(&input)).unwrap(),
    );
    assert_eq!(replay.status.code(), Some(0));
    let result: Value = serde_json::from_slice(&replay.stdout).unwrap();
    assert_eq!(&result["outputs"], outputs);
    assert_eq!(result["state"], json!([]));
}

const LIVE: &str = "fms/v1/demo/dev/CR1-000017/tlm/live";
const HISTORY: &str = "fms/v1/demo/dev/CR1-000017/tlm/hist";

#[test]
fn the_host_requires_every_claim_and_retains_the_original_source_error() {
    use fleetiq_canrover::{Rejection, battery::Reading};
    let artifact = battery();
    let host = super::profile(&artifact);
    let frame = hex(&json!(fixture!("tlm-battery-raw.hex").trim()));
    let input = request(&artifact, &frame);
    let response = live(&input);
    let verify = |value| {
        host.validate_battery(
            LIVE,
            1,
            false,
            &input,
            serde_json::from_value(value).unwrap(),
        )
    };
    let result = verify(response.clone()).unwrap();
    assert_eq!(result.publication(), frame);
    assert_eq!(result.identity().sequence(), 17102);
    assert_eq!(result.identity().boot().get(), 412);
    assert_eq!(result.identity().ring(), "t");
    assert_eq!(result.observations().len(), 21);
    assert_eq!(result.samples().len(), 22);
    let null = &result.samples()[13];
    assert_eq!(
        (null.frame, null.offset_ms, null.signal.index),
        (4, 5000, 2)
    );
    assert_eq!(null.raw, 32767);
    assert_eq!(null.reading, Reading::SourceError);
    assert_eq!(result.frames()[1].recorded_at_ms, Some(1_798_106_400_002));
    assert!(result.position().is_some());
    for (path, replacement) in [
        ("/turn/consumed", json!(1)),
        ("/turn/state", json!([1])),
        ("/turn/identity", json!(["source", "a1"])),
        ("/turn/replies", json!([{"bytes":[1],"durable":true}])),
        ("/turn/outputs/0/endpoint", json!("a2")),
        ("/turn/outputs/0/signal", json!("battery.current")),
        ("/turn/outputs/0/quality", json!("uncertain")),
        ("/turn/outputs/0/value", json!({"Integer":81})),
        ("/turn/outputs/0/value", json!({"Decimal":"80"})),
        ("/turn/outputs/0/time", json!(null)),
        ("/turn/outputs/0/unit", json!("V")),
        ("/turn/outputs", json!([])),
    ] {
        let mut forged = response.clone();
        *forged.pointer_mut(path).unwrap() = replacement;
        assert_eq!(
            verify(forged).unwrap_err(),
            Rejection::InvalidTurn,
            "{path}"
        );
    }
    let mut reordered = response.clone();
    reordered["turn"]["outputs"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    assert_eq!(verify(reordered).unwrap_err(), Rejection::InvalidTurn);
    let mut extra = response.clone();
    extra["turn"]["outputs"]
        .as_array_mut()
        .unwrap()
        .push(response["turn"]["outputs"][0].clone());
    assert_eq!(verify(extra).unwrap_err(), Rejection::InvalidTurn);
    for (topic, qos, retained) in [
        (HISTORY, 1, false),
        (LIVE, 2, false),
        (LIVE, 1, true),
        (super::EVENT, 1, false),
    ] {
        assert!(
            host.validate_battery(
                topic,
                qos,
                retained,
                &input,
                serde_json::from_value(response.clone()).unwrap()
            )
            .is_err()
        );
    }
}

fn numeric(reading: &fleetiq_canrover::battery::Reading) -> Value {
    use fleetiq_canrover::battery::Value::{Decimal, Integer};
    match reading.value() {
        Some(Decimal(text)) => serde_json::from_str(text).unwrap(),
        Some(Integer(n)) => json!(n),
        None => Value::Null,
    }
}

#[test]
fn pinned_dense_and_sparse_revisions_match_every_source_frame() {
    use fleetiq_canrover::battery::{HASH, SLOT};
    let artifact = battery();
    let host = super::profile(&artifact);
    for (topic, wire, source, expected) in [
        (
            LIVE,
            fixture!("tlm-battery-raw.hex"),
            fixture!("tlm-battery-raw.json"),
            fixture!("tlm-battery-decoded.json"),
        ),
        (
            HISTORY,
            fixture!("tlm-battery-raw-hist-unsynced.hex"),
            fixture!("tlm-battery-raw-hist-unsynced.json"),
            fixture!("tlm-battery-decoded-estimated.json"),
        ),
    ] {
        let source: Value = serde_json::from_str(source).unwrap();
        let expected: Value = serde_json::from_str(expected).unwrap();
        let input = request(&artifact, &hex(&json!(wire.trim())));
        let evidence = host
            .validate_battery(
                topic,
                1,
                false,
                &input,
                serde_json::from_value(live(&input)).unwrap(),
            )
            .unwrap();
        assert_eq!(expected["b"], evidence.identity().boot().get());
        assert_eq!(expected["sq"], evidence.identity().sequence());
        assert_eq!(source["pos"], expected["pos"]);
        assert_eq!(source["h"], expected["h"]);
        let frames = source["p"][0]["f"].as_array().unwrap();
        assert_eq!(frames.len(), evidence.frames().len());
        for (frame, raw) in evidence.frames().iter().zip(frames) {
            assert_eq!(raw[0], frame.id);
            assert_eq!(raw[1], frame.offset_ms);
            assert_eq!(hex(&raw[2]), frame.data);
            assert_eq!(raw[3], frame.count);
            assert_eq!(frame.flags, None);
        }
        let part = &expected["p"][0];
        assert_eq!(part["cat"], HASH);
        assert_eq!(part["src"], SLOT);
        if topic == LIVE {
            let header: Vec<u16> = serde_json::from_value(part["i"].clone()).unwrap();
            let layout = evidence.layout(&header).unwrap();
            assert!(layout.sparse.is_empty());
            let mut rows = vec![];
            let mut exceptions = vec![];
            for (r, row) in layout.rows.iter().enumerate() {
                let mut values = vec![json!(row.offset_ms)];
                for (col, cell) in row.cells.iter().enumerate() {
                    let sample = cell.unwrap();
                    assert_eq!(sample.signal.index, header[col]);
                    values.push(numeric(&sample.reading));
                    if sample.reading.quality() != 0 {
                        exceptions.push(json!([r, col, sample.reading.quality()]));
                    }
                }
                rows.push(values);
            }
            assert_eq!(json!(rows), part["r"]);
            assert_eq!(json!(exceptions), part["qx"]);
            let reordered = evidence.layout(&[2, 0, 1]).unwrap();
            assert_eq!(reordered.rows[1].cells[0].unwrap().reading.quality(), 3);
            assert_eq!(
                reordered.rows[0].cells[1].unwrap().signal.key,
                "battery.soc"
            );
            assert!(evidence.layout(&[2, 2]).is_err());
            assert!(evidence.layout(&[32767]).is_err());
        } else {
            assert_eq!(evidence.monotonic_ms(), Some(18500));
            assert_eq!(
                evidence.stable().as_bytes(),
                hex(&super::vectors()["records"][0]["digest_input_hex"])
            );
            assert!(
                evidence
                    .observations()
                    .iter()
                    .all(|o| o.device_recorded_at().is_none())
            );
            let layout = evidence.layout(&[]).unwrap();
            assert!(layout.rows.is_empty());
            let samples: Vec<_> = layout
                .sparse
                .iter()
                .map(|s| {
                    assert_eq!(s.reading.quality(), 0);
                    json!([s.signal.index, s.offset_ms, numeric(&s.reading)])
                })
                .collect();
            assert_eq!(json!(samples), part["s"]);
        }
    }
}

#[test]
fn the_pinned_catalogue_is_resolved_by_index_even_in_reverse_order() {
    use fleetiq_canrover::battery::{NAME, Signal, VERSION};
    use sha2::{Digest, Sha256};
    let bytes = fixture!("example-battery-v1.catalogue.json");
    assert_eq!(
        Sha256::digest(bytes.as_bytes()).as_slice(),
        hex(&json!(
            "8d39fc0069945c35bcc883603297b5aea801f75db62ddd31864a3f19ee13caaf"
        ))
    );
    let catalogue: Value = serde_json::from_str(bytes).unwrap();
    assert_eq!(catalogue["name"], NAME);
    assert_eq!(catalogue["ver"], VERSION);
    assert_eq!(catalogue["m"].as_array().unwrap().len(), 11);
    for entry in catalogue["m"].as_array().unwrap().iter().rev() {
        let signal = Signal::lookup(serde_json::from_value(entry["i"].clone()).unwrap()).unwrap();
        assert_eq!(signal.key, entry["k"]);
        assert_eq!(signal.unit, entry["u"]);
    }
}

#[test]
fn malformed_device_telemetry_and_overfull_samples_fail_in_both_builds() {
    use super::{LIVE_BINARY, replace};
    use fleetiq_canrover::Rejection;
    let artifact = battery();
    let mut host = super::profile(&artifact);
    host.max_payload = 16_384;
    let raw = hex(&json!(fixture!("tlm-battery-raw.hex").trim()));
    let response = live(&request(&artifact, &raw));
    let frame = b"\x84\x19\x03\x01\x00\x48\x13\xf8\xfe\x57\xa2\x43\x00\xff\x18\x32";
    let expanded = replace(
        &raw,
        &[b"af\x88", frame.as_slice()].concat(),
        &[b"af\x18\xf8".as_slice(), &frame.repeat(241)].concat(),
    );
    for bytes in [
        replace(&raw, b"cfix\x03", b"cfix\x01"),
        replace(&raw, b"clat", b"claz"),
        replace(&raw, b"cpos", b"cpos\x00"),
        replace(&raw, b"clat\xfb\x40", b"clat\xfb\x41"),
        replace(&raw, b"ba1", b"ba2"),
        replace(&raw, b"cbus\x00", b"cbus\x01"),
        replace(&raw, b"bt0", b"bm0"),
        replace(&raw, b"gnss", b"dest"),
        replace(&raw, b"\xa9ab", b"\xaaab")
            .into_iter()
            .chain(*b"dringae")
            .collect(),
        replace(&raw, b"\xa9ab", b"\xaaab")
            .into_iter()
            .chain(*b"crev\x01")
            .collect(),
        replace(&raw, b"\x19\x03\x01", b"\x19\x08\x00"),
        replace(
            &raw,
            b"\x84\x19\x04\x04\x06\x41\x03\x05",
            b"\x85\x19\x04\x04\x06\x41\x03\x05\x08",
        ),
        replace(&raw, b"\xa3af", b"\xa4af\x81\x84\x01\x00\x40\x01ai"),
        replace(&raw, b"\xa9ab", b"\xaaab\x01"),
        replace(&raw, b"\xa9ab", b"\xaaab"),
        replace(&raw, b"\x19\x01\x9c", b"\x00"),
        expanded,
    ] {
        let input = request(&artifact, &bytes);
        let mut forged = response.clone();
        forged["turn"]["consumed"] = json!(bytes.len());
        assert_eq!(
            host.validate_battery(
                LIVE,
                1,
                false,
                &input,
                serde_json::from_value(forged).unwrap()
            )
            .unwrap_err(),
            Rejection::Format
        );
        let rejected = run_released_worker(
            &mut Command::new(LIVE_BINARY),
            serde_json::to_vec(&input).unwrap(),
        );
        assert_eq!(rejected.status.code(), Some(2));
        assert!(rejected.stderr.is_empty() && rejected.stdout.is_empty());
    }
}

fn publication(frames: &[u8]) -> Vec<u8> {
    [
        b"\xa7ab\x01ap\x81\xa3af".as_slice(),
        frames,
        b"cbus\x00csrcba1bm0\x00bmtctlmbpv\x82\x01\x00bsq\x00btq\xa1csrcdnone",
    ]
    .concat()
}

#[test]
fn short_unknown_and_on_change_frames_cannot_fabricate_measurements() {
    use fleetiq_canrover::{TelemetryDelivery, battery::Reading};
    let artifact = battery();
    let host = super::profile(&artifact);
    // Two short 301s. The extended alias, unknown standard ID and
    // FD on-change frame are separate evidence, even at tied offsets.
    let bytes = publication(
        &[
            b"\x85".as_slice(),
            b"\x85\x19\x03\x01\x01\x45\x27\x11\xff\xff\xff\x02\x00",
            b"\x84\x19\x03\x01\x00\x46\x00\x00\x80\x00\xfe\xff\x00",
            b"\x85\x19\x03\x01\x01\x42\x00\x10\x02\x01",
            b"\x84\x19\x05\x55\x02\x41\x00\x03",
            b"\x85\x19\x04\x04\x03\x4c\x04abcdefghijk\x01\x06",
        ]
        .concat(),
    );
    let input = request(&artifact, &bytes);
    let response = live(&input);
    let result = host
        .validate_battery(
            LIVE,
            0,
            false,
            &input,
            serde_json::from_value(response).unwrap(),
        )
        .unwrap();
    assert_eq!(result.delivery(), TelemetryDelivery::LiveCopy);
    assert_eq!(result.frames()[0].flags, Some(0));
    assert_eq!(result.frames()[1].flags, None);
    assert!(!result.frames()[2].known());
    assert!(!result.frames()[3].known());
    assert_eq!(result.frames()[3].id, 0x555);
    assert_eq!(result.frames()[4].data, b"\x04abcdefghijk");
    assert_eq!(result.observations().len(), 5);
    let layout = result.layout(&[0, 1, 2, 3, 4]).unwrap();
    assert_eq!(layout.rows.len(), 2);
    let first = &layout.rows[0].cells;
    assert_eq!(first[0].unwrap().reading, Reading::SourceError);
    assert_eq!(first[2].unwrap().reading.quality(), 4);
    assert_eq!(numeric(&first[2].unwrap().reading), json!(-3276.8));
    assert_eq!(first[3].unwrap().reading, Reading::NotAvailable);
    assert!(first[4].is_none());
    let second = &layout.rows[1].cells;
    assert_eq!(second[0].unwrap().reading, Reading::NotAvailable);
    assert_eq!(second[1].unwrap().reading.quality(), 4);
    assert_eq!(numeric(&second[1].unwrap().reading), json!(100.01));
    assert_eq!(numeric(&second[2].unwrap().reading), json!(-0.1));
    assert!(second[3].is_none());
    assert_eq!(layout.sparse.len(), 1);
    assert_eq!(layout.sparse[0].signal.index, 10);
    assert!(result.layout(&[10]).is_err());
}

#[test]
fn the_worker_and_evidence_stop_at_the_same_output_budget() {
    let artifact = battery();
    let mut host = super::profile(&artifact);
    host.max_payload = 16384;
    let frames = [
        b"\x98\xf0".as_slice(),
        &b"\x84\x19\x03\x01\x00\x47\x00\x01\x00\x02\x03\x04\x05\x01".repeat(240),
    ]
    .concat();
    let bytes = publication(&frames);
    let input = request(&artifact, &bytes);
    let response = live(&input);
    let verify = |profile: &fleetiq_canrover::BootProfile<'_>| {
        profile
            .validate_battery(
                LIVE,
                1,
                false,
                &input,
                serde_json::from_value(response.clone()).unwrap(),
            )
            .map(|evidence| {
                assert_eq!(evidence.observations().len(), 1200);
                assert_eq!(evidence.layout(&[0, 1, 2, 3, 4]).unwrap().rows.len(), 240);
                assert!(evidence.layout(&[0, 1, 2, 3, 4, 5]).is_err());
            })
    };
    verify(&host).unwrap();
    host.max_payload = bytes.len() - 1;
    assert_eq!(
        verify(&host).unwrap_err(),
        fleetiq_canrover::Rejection::Format
    );
    host.max_payload = bytes.len();
    host.artifact_sha256[0] ^= 1;
    assert_eq!(
        verify(&host).unwrap_err(),
        fleetiq_canrover::Rejection::Mismatch
    );
}

#[test]
fn a_position_only_batch_preserves_the_no_fix_map_and_emits_nothing() {
    let artifact = battery();
    let host = super::profile(&artifact);
    let frame = b"\xa7ab\x01bm0\x00bmtctlmbpv\x82\x01\x00bsq\x00btq\xa1csrcdnonecpos\xa1cfix\x00";
    let input = request(&artifact, frame);
    let evidence = host
        .validate_battery(
            LIVE,
            1,
            false,
            &input,
            serde_json::from_value(live(&input)).unwrap(),
        )
        .unwrap();
    assert_eq!(evidence.position(), Some(b"\xa1cfix\x00".as_slice()));
    assert!(evidence.frames().is_empty());
    assert_eq!(evidence.observations(), []);
}

#[test]
fn raw_times_must_start_at_the_oldest_frame_or_the_only_current_fix() {
    use super::{LIVE_BINARY, replace};
    use fleetiq_canrover::Rejection;
    let artifact = battery();
    let host = super::profile(&artifact);
    let raw = hex(&json!(fixture!("tlm-battery-raw.hex").trim()));
    let point = b"\xa4at\x1b\x00\x00\x01\xa2\xa7\x7e\x45\x00cfix\x02clat\x00clon\x00";
    let position = [
        b"\xa7ab\x01bmtctlmbpv\x82\x01\x00bsq\x00bt0".as_slice(),
        b"\x1b\x00\x00\x01\xa2\xa7\x7e\x45\x00btq\xa2cage\x01csrcdgnsscpos",
        point,
    ]
    .concat();
    let stale = replace(
        &position,
        b"at\x1b\x00\x00\x01\xa2\xa7\x7e\x45\x00",
        b"at\x1b\x00\x00\x01\xa2\xa7\x7e\x45\x01",
    );
    for valid in [position, replace(&stale, b"cfix\x02", b"cfix\x00")] {
        let input = request(&artifact, &valid);
        let evidence = host
            .validate_battery(
                LIVE,
                1,
                false,
                &input,
                serde_json::from_value(live(&input)).unwrap(),
            )
            .unwrap();
        assert_eq!(evidence.observations(), []);
    }
    let unsynced = b"\xa7ab\x01bm0\x00bmtctlmbpv\x82\x01\x00bsq\x00btq\xa1csrcdnonecpos";
    for invalid in [
        replace(&raw, b"\x19\x03\x01\x00", b"\x19\x03\x01\x01"),
        stale,
        [unsynced.as_slice(), point].concat(),
        [unsynced.as_slice(), b"\xa2cfix\x00csat\x03"].concat(),
    ] {
        let input = request(&artifact, &invalid);
        let forged = json!({
            "execution":input.execution,
            "turn":{
                "consumed":invalid.len(),"state":[],"identity":null,"replies":[],"outputs":[]
            }
        });
        assert_eq!(
            host.validate_battery(
                LIVE,
                1,
                false,
                &input,
                serde_json::from_value(forged).unwrap()
            )
            .unwrap_err(),
            Rejection::Format
        );
        let rejected = run_released_worker(
            &mut Command::new(LIVE_BINARY),
            serde_json::to_vec(&input).unwrap(),
        );
        assert_eq!(rejected.status.code(), Some(2));
        assert!(rejected.stdout.is_empty() && rejected.stderr.is_empty());
    }
}

#[test]
fn the_reference_starts_a_new_row_for_a_repeated_number_even_across_widths() {
    let artifact = battery();
    let host = super::profile(&artifact);
    let raw = publication(
        b"\x82\x85\x19\x03\x02\x00\x42\x00\x01\x01\x01\x84\x19\x03\x02\x19\x10\x92\x42\x00\x02\x01",
    );
    let input = request(&artifact, &raw);
    let evidence = host
        .validate_battery(
            LIVE,
            1,
            false,
            &input,
            serde_json::from_value(live(&input)).unwrap(),
        )
        .unwrap();
    let layout = evidence.layout(&[5]).unwrap();
    assert_eq!(layout.rows.len(), 1);
    assert_eq!(layout.rows[0].offset_ms, 4242);
    assert_eq!(evidence.samples().len(), 1);
    assert_eq!(evidence.samples()[0].frame, 1);
    assert!(!format!("{layout:?}").contains("4242"));
    assert!(!format!("{:?}", layout.rows[0]).contains("4242"));
}

#[path = "battery/equipment.rs"]
mod equipment;

#[test]
fn historical_catalogue_decodes_the_same_frame_without_live_authority() {
    use fleetiq_canrover::battery::{Catalogue, Value as Number};
    use sha2::{Digest, Sha256};
    let mut expected: Value =
        serde_json::from_str(fixture!("example-battery-v1.catalogue.json")).unwrap();
    expected["ver"] = json!(2);
    expected["m"][3]["can"]["off"] = json!(-42);
    let corrected = fixture!("example-battery-v2.catalogue.json");
    assert_eq!(serde_json::from_str::<Value>(corrected).unwrap(), expected);
    assert_eq!(
        Sha256::digest(corrected.as_bytes()).as_slice(),
        hex(&json!(
            "e48724d12d2912028216088b07db27d8310a92f9e1d5667030cc09944e099793"
        ))
    );
    let artifact = battery();
    let host = super::profile(&artifact);
    let raw = hex(&json!(fixture!("tlm-battery-raw.hex").trim()));
    let mut input = request(&artifact, &raw);
    let original = live(&input);
    assert_eq!(
        original["turn"]["outputs"][3]["value"],
        json!({"Integer":27})
    );
    input.state = b"b5a1faa0f7f14870".to_vec();
    let output = live(&input);
    assert_eq!(output["turn"]["outputs"][3]["value"], json!({"Integer":25}));
    assert_eq!(output["turn"]["state"], json!(input.state));
    assert_eq!(output["turn"]["replies"], json!([]));
    assert!(
        host.validate_battery(
            LIVE,
            1,
            false,
            &input,
            serde_json::from_value(output.clone()).unwrap()
        )
        .is_err()
    );
    let check = |selected, proposal| {
        host.interpret_battery(selected, &input, serde_json::from_value(proposal).unwrap())
    };
    let result = check(Catalogue::Corrected, output.clone()).unwrap();
    assert_eq!(result.samples()[3].raw, 67);
    assert_eq!(
        result.samples()[3].reading.value(),
        Some(&Number::Integer(25))
    );
    assert_eq!(result.samples()[13].reading.quality(), 3);
    assert!(check(Catalogue::Original, output.clone()).is_err());
    for (field, invalid) in [
        ("/turn/state", json!([])),
        ("/turn/outputs", original["turn"]["outputs"].clone()),
        ("/turn/consumed", json!(1)),
    ] {
        let mut proposal = output.clone();
        *proposal.pointer_mut(field).unwrap() = invalid;
        assert!(check(Catalogue::Corrected, proposal).is_err());
    }
}
