//! Independent proposals at the native verifier seam. The Linux suite
//! separately requires actual admitted guest outputs for the same profile.
#![cfg(test)]

use fleetiq_canrover::{BootProfile, Rejection, battery::Reading};
use fleetiq_protocol_sdk::{
    DecodedMeasurement, DecodedOutput, DecodedValue, DeviceEndpointId, ObservationQuality,
    SourceSignalId, UnitId,
    live_wire::{LiveRequest, LiveResponse, LiveTurn},
    replay_wire::{ReplayOutput, replay_fingerprint},
};
use fleetiq_test_support::settings;
use hegel::{TestCase, generators as gs};
use sha2::{Digest, Sha256};

const TOPIC: &str = "fms/v1/demo/dev/CR1-000017/tlm/live";

fn request(frames: &[u8]) -> LiveRequest {
    let mut unread = b"\xa7ab\x01ap\x81\xa3af".to_vec();
    unread.extend(frames);
    unread.extend(b"cbus\x00csrcba1bm0\x00bmtctlmbpv\x82\x01\x00bsq\x00btq\xa1csrcdnone");
    LiveRequest {
        policy: 1,
        execution: replay_fingerprint(),
        package_id: "canrover.fms".into(),
        package_version: "1".into(),
        artifact: b"synthetic".to_vec(),
        unread,
        state: vec![],
        identify: false,
    }
}

fn profile() -> BootProfile<'static> {
    BootProfile {
        org: "demo",
        did: "CR1-000017",
        max_payload: 16384,
        artifact_sha256: Sha256::digest(b"synthetic").into(),
    }
}

fn response(input: &LiveRequest, outputs: Vec<ReplayOutput>) -> LiveResponse {
    LiveResponse {
        execution: input.execution,
        turn: Some(LiveTurn {
            consumed: input.unread.len(),
            identity: None,
            state: vec![],
            outputs,
            replies: vec![],
        }),
    }
}

fn decimal(key: &str, quantity: f64, unit: &str, warning: bool) -> ReplayOutput {
    let quality = if warning {
        ObservationQuality::Uncertain
    } else {
        ObservationQuality::Good
    };
    let measurement = DecodedMeasurement::new(
        DecodedValue::Decimal(quantity.to_string().parse().unwrap()),
        Some(UnitId::new(unit).unwrap()),
        quality,
    )
    .unwrap();
    ReplayOutput::try_from_output(&DecodedOutput::new(
        DeviceEndpointId::new("a1").unwrap(),
        SourceSignalId::new(key).unwrap(),
        measurement,
        None,
    ))
    .unwrap()
}

#[hegel::test(settings())]
fn signed_current_short_fields_and_reordered_columns(tc: TestCase) {
    let amps = tc.draw(gs::integers::<i16>());
    let volts = tc.draw(gs::integers::<u16>());
    let charge = tc.draw(gs::integers::<u8>());
    let header = tc.draw(gs::permutations(&[0_u16, 1, 2, 3, 4]));
    let mut frames = b"\x81\x84\x19\x03\x01\x00\x45".to_vec();
    frames.extend(volts.to_be_bytes());
    frames.extend(amps.to_be_bytes());
    frames.extend([charge, 1]);
    let input = request(&frames);
    let mut outputs = vec![];
    if charge < 254 {
        outputs.push(decimal(
            "battery.soc",
            f64::from(charge) / 2.0,
            "%",
            charge > 200,
        ));
    }
    outputs.push(decimal(
        "battery.voltage",
        f64::from(volts) / 100.0,
        "V",
        volts > 10000,
    ));
    if amps != i16::MAX {
        outputs.push(decimal(
            "battery.current",
            f64::from(amps) / 10.0,
            "A",
            amps.unsigned_abs() > 10000,
        ));
    }
    let host = profile();
    let evidence = host
        .validate_battery(TOPIC, 1, false, &input, response(&input, outputs))
        .unwrap();
    let layout = evidence.layout(&header).unwrap();
    assert_eq!(layout.rows.len(), 1);
    assert!(layout.sparse.is_empty());
    for (&index, cell) in header.iter().zip(&layout.rows[0].cells) {
        match index {
            0 => {
                let reading = &cell.unwrap().reading;
                assert_eq!(
                    reading.quality(),
                    match charge {
                        255 => 2,
                        254 => 3,
                        201.. => 4,
                        _ => 0,
                    }
                );
            }
            1 => assert_eq!(cell.unwrap().raw, i64::from(volts)),
            2 => {
                assert_eq!(cell.unwrap().raw, i64::from(amps));
                assert_eq!(
                    cell.unwrap().reading == Reading::SourceError,
                    amps == i16::MAX
                );
            }
            _ => assert!(cell.is_none()),
        }
    }
}

#[hegel::test(settings())]
fn little_endian_energy_keeps_its_own_offset_and_source_position(tc: TestCase) {
    let counter = tc.draw(gs::integers::<u32>());
    let offset = tc.draw(gs::integers::<u8>().min_value(1).max_value(23));
    let mut frames = b"\x82\x85\x19\x03\x02".to_vec();
    frames.extend([offset, 0x48, 0, 0, 0, 0]);
    frames.extend(counter.to_le_bytes());
    // On-change sample, then the same numeric identifier in the extended namespace.
    frames.extend([1, 4, 0x85, 0x19, 3, 2, 0, 0x42, 0, 0, 0, 1]);
    let input = request(&frames);
    let outputs = vec![
        decimal("battery.charge_current_limit", 0.0, "A", false),
        decimal("battery.discharge_current_limit", 0.0, "A", false),
        decimal(
            "battery.discharged_energy",
            f64::from(counter) / 10.0,
            "kW.h",
            false,
        ),
    ];
    let host = profile();
    let evidence = host
        .validate_battery(TOPIC, 0, false, &input, response(&input, outputs))
        .unwrap();
    assert!(evidence.frames()[0].known());
    assert!(!evidence.frames()[1].known());
    assert_eq!(evidence.frames()[0].flags, Some(4));
    assert_eq!(evidence.frames()[1].flags, Some(1));
    let layout = evidence.layout(&[]).unwrap();
    assert_eq!(layout.sparse.len(), 3);
    let energy = layout.sparse[2];
    assert_eq!(
        (energy.frame, energy.offset_ms, energy.row_offset_ms),
        (0, u32::from(offset), u32::from(offset))
    );
    assert_eq!(energy.raw, i64::from(counter));
    assert_eq!(evidence.layout(&[7]).unwrap_err(), Rejection::Format);
}

#[path = "battery/limits.rs"]
mod limits;
