//! Exercise the full synthetic evaluator budgets through independently
//! proposed host inputs. The isolated suite covers the per-revision limit.
use super::*;
use fleetiq_canrover::battery::equipment::{Changes, Clock, Equipment, Error};

fn apply(
    host: &BootProfile<'_>,
    state: &mut Equipment<'_>,
    sequence: u32,
    frames: &[u8],
    outputs: Vec<ReplayOutput>,
) -> Result<Changes, Error> {
    let mut input = request(frames);
    let at = input.unread.windows(3).position(|k| k == b"bsq").unwrap() + 3;
    let sq = 65_536 + sequence;
    input
        .unread
        .splice(at..=at, [0x1a].into_iter().chain(sq.to_be_bytes()));
    let evidence = host
        .validate_battery(TOPIC, 1, false, &input, response(&input, outputs))
        .unwrap();
    state.apply(
        &evidence,
        Clock::Anchored {
            t0_ms: 1_798_106_400_000,
            anchor_sequence: 4,
        },
        None,
    )
}

const EMPTY: &[u8] = b"\x81\x84\x19\x03\x01\x00\x40\x01";

#[test]
fn at_the_winner_limit_an_exact_repeat_is_still_recognized() {
    let host = profile();
    let mut state = Equipment::new(&host);
    for seq in 0..4096 {
        assert_eq!(
            apply(&host, &mut state, seq, EMPTY, vec![]),
            Ok(Changes::default())
        );
    }
    assert_eq!(
        apply(&host, &mut state, 4096, EMPTY, vec![]),
        Err(Error::Capacity)
    );
    assert_eq!(
        apply(&host, &mut state, 0, EMPTY, vec![]),
        Ok(Changes::default())
    );
}

#[test]
fn unknown_identifier_exhaustion_preserves_known_ids_and_does_not_claim_a_winner() {
    let host = profile();
    let mut state = Equipment::new(&host);
    for seq in 0..64 {
        let mut frames = vec![0x99, 4, 0];
        for id in 0..1024 {
            frames.extend([0x85, 0x1a]);
            frames.extend((65_536_u32 + seq * 1024 + id).to_be_bytes());
            frames.extend([0, 0x40, 1, 1]);
        }
        let changes = apply(&host, &mut state, seq, &frames, vec![]).unwrap();
        assert_eq!(changes.events.len(), 128);
    }
    let fresh = b"\x81\x84\x19\x05\x55\x00\x40\x01";
    let repeat = b"\x81\x85\x1a\x00\x01\x00\x00\x00\x40\x01\x01";
    assert_eq!(
        apply(&host, &mut state, 64, fresh, vec![]),
        Err(Error::Capacity)
    );
    assert_eq!(
        apply(&host, &mut state, 64, repeat, vec![]),
        Ok(Changes::default())
    );
}

fn mode() -> ReplayOutput {
    let reading = DecodedMeasurement::new(
        DecodedValue::Integer(4),
        Some(UnitId::new("1").unwrap()),
        ObservationQuality::Good,
    )
    .unwrap();
    ReplayOutput::try_from_output(&DecodedOutput::new(
        DeviceEndpointId::new("a1").unwrap(),
        SourceSignalId::new("battery.mode").unwrap(),
        reading,
        None,
    ))
    .unwrap()
}

#[test]
fn the_rule_budget_counts_observations_and_rejects_without_partial_effects() {
    let host = profile();
    let mut state = Equipment::new(&host);
    let mut frames = vec![0x99, 4, 0];
    frames.extend(b"\x84\x19\x04\x04\x00\x41\x04\x01".repeat(1024));
    for seq in 0..64 {
        let outputs = (0..1024).map(|_| mode()).collect();
        let changes = apply(&host, &mut state, seq, &frames, outputs).unwrap();
        assert_eq!(changes.alarms.len(), usize::from(seq == 0));
    }
    let extra = b"\x81\x84\x19\x04\x04\x00\x41\x04\x01";
    assert_eq!(
        apply(&host, &mut state, 64, extra, vec![mode()]),
        Err(Error::Capacity)
    );
    assert_eq!(
        apply(&host, &mut state, 64, EMPTY, vec![]),
        Ok(Changes::default())
    );
}
