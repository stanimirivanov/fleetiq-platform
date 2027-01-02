//! Published rc.3 vectors through the device-to-platform stream boundary.
#![cfg(test)]
use fleetiq_protocol_host::record::{Phase, Preflight, preflight};
use serde_json::Value;

macro_rules! vectors {
    ($file:literal) => {
        serde_json::from_str::<Value>(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/",
            $file
        )))
        .unwrap()
    };
}

fn bytes(case: &Value) -> Vec<u8> {
    case["hex"]
        .as_str()
        .unwrap()
        .split_ascii_whitespace()
        .map(|pair| u8::from_str_radix(pair, 16).unwrap())
        .collect()
}

#[test]
fn splits_and_coalesces_one_device_packet_at_a_time() {
    let base = vectors!("base.json");
    for case in base["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let data = bytes(case);
        let phase = if name == "hello" {
            Phase::Hello
        } else {
            Phase::Authorized
        };
        for split in 0..=data.len() {
            let (left, right) = data.split_at(split);
            if split < data.len() && !matches!(name, "coalesced" | "too_long") {
                assert!(
                    matches!(preflight(left, phase), Preflight::NeedMore),
                    "{name} at {split}"
                );
            }
            let joined = [left, right].concat();
            let result = preflight(&joined, phase);
            match name {
                "truncated" => assert!(matches!(result, Preflight::NeedMore)),
                "coalesced" => {
                    let Preflight::Ready(first) = result else {
                        panic!()
                    };
                    assert_eq!(first.bytes().len(), 99);
                    let Preflight::Ready(second) = preflight(&joined[99..], phase) else {
                        panic!()
                    };
                    assert_eq!(second.bytes().len(), 137);
                }
                "wrong_crc" | "count_mismatch" | "too_long" => {
                    assert!(matches!(result, Preflight::Close));
                }
                _ if case["direction"] == "FleetIQ to device" && name != "ping" => {
                    assert!(matches!(result, Preflight::Close));
                }
                _ => {
                    let Preflight::Ready(packet) = result else {
                        panic!("{name}")
                    };
                    assert_eq!(packet.bytes(), data);
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod guest;

#[cfg(target_os = "linux")]
#[test]
fn isolated_guest_agrees_on_every_inbound_base_packet_and_r1() {
    use fleetiq_protocol_sdk::record_wire::{PacketProposal, RecordPins, RecordRequest};
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let artifact = guest::build("fleetiq-tcp");
    let pins = RecordPins::reviewed("fleetiq.tcp".into(), "1".into(), &artifact);
    let base = vectors!("base.json");
    let delivery = vectors!("delivery.json");
    for case in base["cases"]
        .as_array()
        .unwrap()
        .iter()
        .chain(["identity_only", "mixed_three"].map(|name| &delivery["packets"][name]))
    {
        let data = bytes(case);
        let phase = if case["name"] == "hello" {
            Phase::Hello
        } else {
            Phase::Authorized
        };
        let Preflight::Ready(checked) = preflight(&data, phase) else {
            continue;
        };
        let request = RecordRequest {
            pins: pins.clone(),
            artifact: artifact.clone(),
            packet: checked.bytes().to_vec(),
        };
        let mut child = Command::new(env!("CARGO_BIN_EXE_fleetiq-protocol-record"))
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(&request).unwrap())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{}", case["name"]);
        let proposal: PacketProposal = serde_json::from_slice(&output.stdout).unwrap();
        if proposal.kind == 0x10 {
            let items = checked.telemetry(&proposal).unwrap();
            for (index, item) in items.iter().enumerate() {
                let invalid = matches!(
                    case["name"].as_str(),
                    Some("fd_length_nine" | "unknown_required")
                ) || item.body().len() < 24;
                assert_eq!(item.decode().is_err(), invalid, "{} {index}", case["name"]);
            }
            let mut forged = proposal;
            forged.items.last_mut().unwrap().offset += 1;
            let Preflight::Ready(rechecked) = preflight(&data, phase) else {
                panic!()
            };
            assert!(rechecked.telemetry(&forged).is_none());
        } else {
            assert!(checked.agree(&proposal).is_some());
        }
    }
}

#[test]
fn r1_all_identities_precede_any_custody_work() {
    let delivery = vectors!("delivery.json");
    let packets = &delivery["packets"];
    for name in ["short_identity", "bad_boot", "duplicate_identity"] {
        assert!(
            matches!(
                preflight(&bytes(&packets[name]), Phase::Authorized),
                Preflight::Close
            ),
            "{name}"
        );
    }
    for (name, count) in [("identity_only", 1), ("mixed_three", 3)] {
        let data = bytes(&packets[name]);
        let Preflight::Ready(checked) = preflight(&data, Phase::Authorized) else {
            panic!("{name}")
        };
        let mut proposal = fleetiq_protocol_host::record::expected_packet(&data).unwrap();
        assert_eq!(proposal.items.len(), count);
        if count == 1 {
            assert_eq!(proposal.items[0].size, 12);
        }
        proposal.items.last_mut().unwrap().offset += 1;
        assert!(checked.agree(&proposal).is_none());
    }
}

#[test]
fn r12_rejects_downgrade_and_changes_of_major_or_phase() {
    let compatibility = vectors!("compatibility.json");
    for (name, phase) in [
        ("withdrawn", Phase::Hello),
        ("mixed", Phase::Authorized),
        ("unknown_type", Phase::Authorized),
    ] {
        assert!(
            matches!(
                preflight(&bytes(&compatibility["new"][name]), phase),
                Preflight::Close
            ),
            "{name}"
        );
    }
    let base = vectors!("base.json");
    for case in base["cases"].as_array().unwrap() {
        match case["name"].as_str().unwrap() {
            "hello" => assert!(matches!(
                preflight(&bytes(case), Phase::Authorized),
                Preflight::Close
            )),
            "event" => assert!(matches!(
                preflight(&bytes(case), Phase::Hello),
                Preflight::Close
            )),
            _ => {}
        }
    }
}

#[path = "stream/telemetry.rs"]
mod telemetry;

#[path = "stream/events.rs"]
mod events;
