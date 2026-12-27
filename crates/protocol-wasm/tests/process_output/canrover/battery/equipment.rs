//! Exercise the actual isolated decoder, host verifier and normaliser together.
use super::{LIVE, battery, live, request};
use fleetiq_canrover::{
    BootProfile,
    battery::equipment::{Changes, Clock, Current, Equipment, Rule, Transition},
};
use fleetiq_protocol_sdk::live_wire::LiveRequest;

const BASE: u64 = 1_798_106_400_000;

fn batch(artifact: &[u8], sequence: u8, at: u64, frames: &[&[u8]]) -> LiveRequest {
    let mut raw = b"\xa7ab\x01ap\x81\xa3af".to_vec();
    raw.push(0x80 + u8::try_from(frames.len()).unwrap());
    for frame in frames {
        raw.extend_from_slice(frame);
    }
    raw.extend(b"cbus\x00csrcba1bmtctlmbpv\x82\x01\x00bsq");
    raw.push(sequence);
    raw.extend(b"bt0\x1b");
    raw.extend((BASE + at).to_be_bytes());
    raw.extend(b"btq\xa2cage\x01csrcdgnss");
    request(artifact, &raw)
}

fn verified<'a>(
    host: &'a BootProfile<'_>,
    input: &'a LiveRequest,
) -> fleetiq_canrover::BatteryEvidence<'a> {
    host.validate_battery(
        LIVE,
        1,
        false,
        input,
        serde_json::from_value(live(input)).unwrap(),
    )
    .unwrap()
}

// Half-percent units. Each frame also carries the two independent temperature bits.
fn battery_frame(dt: u8, soc: u8, bits: u8) -> [u8; 14] {
    [0x84, 0x19, 3, 1, dt, 0x47, 0, 0, 0, 0, soc, 65, bits, 1]
}

#[test]
fn threshold_edges_bits_and_sparse_fault_use_the_frame_time_and_original_aid() {
    use Rule::{Fault, LowCharge, TemperatureCritical, TemperatureHigh};
    use Transition::{Active, Cleared};
    let artifact = battery();
    let host = super::super::profile(&artifact);
    let input = batch(
        &artifact,
        1,
        0,
        &[
            &battery_frame(0, 40, 0),
            &battery_frame(2, 39, 3),
            b"\x85\x19\x04\x04\x03\x41\x04\x01\x04",
            &battery_frame(4, 40, 2),
            &battery_frame(5, 255, 2),
            &battery_frame(6, 254, 2),
            &battery_frame(7, 201, 2),
            b"\x84\x19\x03\x01\x08\x40\x01",
            &battery_frame(9, 43, 2),
            &battery_frame(10, 44, 0),
            b"\x84\x19\x04\x04\x0b\x41\x03\x01",
        ],
    );
    let mut state = Equipment::new(&host);
    let changes = state
        .apply(&verified(&host, &input), Clock::Device, None)
        .unwrap();
    let timeline: Vec<_> = changes
        .alarms
        .iter()
        .map(|a| {
            assert!(!a.history);
            (
                a.at_ms - BASE,
                a.rule,
                a.rule.severity(),
                a.transition,
                a.aid,
            )
        })
        .collect();
    assert_eq!(
        timeline,
        [
            (2, LowCharge, 2, Active, 1),
            (2, TemperatureHigh, 2, Active, 2),
            (2, TemperatureCritical, 3, Active, 3),
            (3, Fault, 3, Active, 4),
            (4, TemperatureHigh, 2, Cleared, 2),
            (10, LowCharge, 2, Cleared, 1),
            (10, TemperatureCritical, 3, Cleared, 3),
            (11, Fault, 3, Cleared, 4),
        ]
    );
    assert_eq!(changes.alarms[0].rule.key(), "battery.soc_low");
    assert_eq!(changes.alarms[3].rule.key(), "battery.fault");
    assert_eq!(
        changes.alarms[0].value,
        fleetiq_canrover::battery::Value::Decimal("19.5".into())
    );
}

fn historical(mut input: LiveRequest) -> LiveRequest {
    input.unread[0] += 1;
    input.unread.splice(4..4, *b"ah\xf5");
    input
}

fn history<'a>(
    host: &'a BootProfile<'_>,
    input: &'a LiveRequest,
) -> fleetiq_canrover::BatteryEvidence<'a> {
    host.validate_battery(
        super::HISTORY,
        1,
        false,
        input,
        serde_json::from_value(live(input)).unwrap(),
    )
    .unwrap()
}

#[test]
fn unknown_ids_are_grouped_once_and_replay_cannot_repeat_or_replace_effects() {
    use fleetiq_canrover::battery::equipment::{CanId, Error};
    let artifact = battery();
    let host = super::super::profile(&artifact);
    let mut state = Equipment::new(&host);
    let first = batch(
        &artifact,
        1,
        0,
        &[
            b"\x84\x19\x05\x55\x02\x40\x01",
            b"\x85\x19\x03\x01\x00\x40\x01\x01",
            b"\x84\x19\x05\x55\x03\x40\x01",
            &battery_frame(1, 39, 0),
        ],
    );
    let input = verified(&host, &first);
    let effects = state.apply(&input, Clock::Device, None).unwrap();
    assert_eq!(effects.alarms.len(), 1);
    let [event] = effects.events.as_slice() else {
        panic!("expected one event")
    };
    assert_eq!((event.key(), event.severity()), ("data.unknown_id", 1));
    assert_eq!(
        (event.source(), event.bus(), event.catalogue()),
        ("a1", 0, "778f39368af46d84")
    );
    assert_eq!(event.ids, [CanId::Extended(0x301), CanId::Standard(0x555)]);
    assert_eq!(
        Equipment::new(&host)
            .apply(&input, Clock::Device, None)
            .unwrap(),
        effects
    );
    let retry = historical(first);
    assert_eq!(
        state
            .apply(&history(&host, &retry), Clock::Device, None)
            .unwrap(),
        Changes::default()
    );
    let conflict = batch(&artifact, 1, 0, &[&battery_frame(0, 44, 0)]);
    assert_eq!(
        state.apply(&verified(&host, &conflict), Clock::Device, None),
        Err(Error::Conflict)
    );
    let mut unknown: Vec<_> = (0..17_u8)
        .map(|id| [0x84, 0x19, 5, id, 0, 0x40, 1])
        .collect();
    unknown.push([0x84, 0x19, 5, 0x55, 0, 0x40, 1]);
    let second = batch(
        &artifact,
        2,
        20,
        &unknown.iter().map(<[_; 7]>::as_slice).collect::<Vec<_>>(),
    );
    let fresh = state
        .apply(&verified(&host, &second), Clock::Device, None)
        .unwrap();
    assert_eq!(
        fresh
            .events
            .iter()
            .map(|event| event.ids.len())
            .collect::<Vec<_>>(),
        [8, 8, 1]
    );
    assert_eq!(fresh.events[2].ids, [CanId::Standard(0x510)]);
    let clear = batch(&artifact, 3, 21, &[&battery_frame(0, 44, 0)]);
    let closed = state
        .apply(&verified(&host, &clear), Clock::Device, None)
        .unwrap();
    assert_eq!(
        (closed.alarms[0].transition, closed.alarms[0].aid),
        (Transition::Cleared, 1)
    );
}

#[test]
fn older_evidence_pairs_history_and_moves_only_the_current_start() {
    use Rule::{LowCharge, TemperatureHigh};
    use Transition::{Active, Cleared};
    let artifact = battery();
    let host = super::super::profile(&artifact);
    let mut state = Equipment::new(&host);
    let now = batch(&artifact, 6, 100, &[&battery_frame(0, 39, 0)]);
    let live = state
        .apply(&verified(&host, &now), Clock::Device, None)
        .unwrap();
    assert_eq!(live.alarms[0].aid, 1);
    let past = historical(batch(
        &artifact,
        5,
        50,
        &[
            &battery_frame(0, 38, 1),
            &battery_frame(1, 44, 1),
            &battery_frame(2, 39, 0),
        ],
    ));
    let older = state
        .apply(&history(&host, &past), Clock::Device, None)
        .unwrap();
    let timeline: Vec<_> = older
        .alarms
        .iter()
        .map(|a| (a.at_ms - BASE, a.rule, a.transition, a.aid, a.history))
        .collect();
    assert_eq!(
        timeline,
        [
            (50, LowCharge, Active, 2, true),
            (50, TemperatureHigh, Active, 3, true),
            (51, LowCharge, Cleared, 2, true),
            (52, LowCharge, Active, 1, false),
            (52, TemperatureHigh, Cleared, 3, true),
        ]
    );
    // Even a late live copy cannot clear a newer episode or cross a known clear.
    let old = batch(
        &artifact,
        4,
        5,
        &[&battery_frame(0, 39, 0), &battery_frame(1, 44, 0)],
    );
    let completed = state
        .apply(&verified(&host, &old), Clock::Device, None)
        .unwrap();
    assert_eq!(completed.alarms.len(), 2);
    assert!(completed.alarms.iter().all(|a| a.aid == 4 && a.history));
    let close = batch(&artifact, 7, 101, &[&battery_frame(0, 44, 0)]);
    let closed = state
        .apply(&verified(&host, &close), Clock::Device, None)
        .unwrap();
    assert_eq!(closed.alarms.len(), 1);
    assert_eq!(
        (
            closed.alarms[0].transition,
            closed.alarms[0].aid,
            closed.alarms[0].history
        ),
        (Cleared, 1, false)
    );
}

#[test]
fn clockless_samples_require_their_own_resolution_and_keep_the_original_time_basis() {
    use fleetiq_canrover::battery::equipment::{Error, TimeQuality};
    let artifact = battery();
    let host = super::super::profile(&artifact);
    let mut state = Equipment::new(&host);
    let raw =
        super::publication(b"\x82\x84\x19\x03\x01\x00\x40\x01\x85\x19\x04\x04\x05\x41\x04\x01\x04");
    let input = request(&artifact, &raw);
    let evidence = verified(&host, &input);
    for clock in [
        Clock::Device,
        Clock::Estimated {
            lo_ms: BASE,
            hi_ms: BASE + 4,
        },
        Clock::Anchored {
            t0_ms: u64::MAX,
            anchor_sequence: 4,
        },
    ] {
        assert_eq!(state.apply(&evidence, clock, None), Err(Error::Time));
    }
    let clock = Clock::Estimated {
        lo_ms: BASE,
        hi_ms: BASE + 5,
    };
    let estimated = state.apply(&evidence, clock, None).unwrap();
    let alarm = &estimated.alarms[0];
    assert_eq!((alarm.at_ms, alarm.aid), (BASE + 5, 1));
    assert_eq!(
        alarm.quality,
        TimeQuality::Estimated {
            lo_ms: BASE,
            hi_ms: BASE + 5
        }
    );
    assert_eq!((alarm.source(), alarm.authority()), ("a1", "equip"));
    let anchored = Clock::Anchored {
        t0_ms: BASE + 10,
        anchor_sequence: 4,
    };
    assert_eq!(
        state.apply(&evidence, anchored, None).unwrap(),
        Changes::default()
    );
    let resolved = Equipment::new(&host)
        .apply(&evidence, anchored, None)
        .unwrap();
    assert_eq!(resolved.alarms[0].at_ms, BASE + 15);
    assert_eq!(
        resolved.alarms[0].quality,
        TimeQuality::Anchored { anchor_sequence: 4 }
    );
}

fn snapshot(host: &BootProfile<'_>, name: &str) -> fleetiq_canrover::Snapshot {
    let examples: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../../contracts/mqtt/canrover/v1/state-examples.json"
    ))
    .unwrap();
    let topic = if name == "meta" { "meta" } else { "status" };
    host.snapshot(
        &format!("fms/v1/demo/dev/CR1-000017/{topic}"),
        &super::hex(&examples[name]["cbor_hex"]),
    )
    .unwrap()
}

fn schedule(host: &BootProfile<'_>) -> fleetiq_canrover::battery::equipment::Schedule {
    use fleetiq_canrover::{
        Snapshot,
        battery::equipment::{Cadence, Schedule, Template},
    };
    let Snapshot::Metadata { boot, lists, .. } = snapshot(host, "meta") else {
        panic!()
    };
    let entries = [
        (0x301, Cadence::Periodic { period_ms: 1000 }),
        (
            0x404,
            Cadence::OnChange {
                keep_alive_ms: 10_000,
            },
        ),
    ];
    let template = Template {
        name: "lab",
        version: 1,
        crc: 0x4683_4516,
        entries: &entries,
    };
    assert!(Schedule::matching(boot, &lists[1], template).is_none());
    assert!(Schedule::matching(boot, &lists[0], Template { crc: 1, ..template }).is_none());
    Schedule::matching(boot, &lists[0], template).unwrap()
}

#[test]
fn silence_uses_only_the_matching_template_and_actual_keep_alive_once_per_outage() {
    use fleetiq_canrover::Snapshot;
    let artifact = battery();
    let host = super::super::profile(&artifact);
    let schedule = schedule(&host);
    let mut state = Equipment::new(&host);
    let start = batch(
        &artifact,
        1,
        0,
        &[
            &battery_frame(0, 39, 3),
            b"\x85\x19\x04\x04\x05\x41\x04\x01\x04",
        ],
    );
    let evidence = verified(&host, &start);
    assert_eq!(
        state
            .apply(&evidence, Clock::Device, Some(&schedule))
            .unwrap()
            .alarms
            .len(),
        4
    );
    let mut unknown = Equipment::new(&host);
    assert_eq!(
        unknown
            .apply(&evidence, Clock::Device, None)
            .unwrap()
            .alarms
            .len(),
        4
    );
    for (sq, at, expected) in [
        (2, 3000, &[][..]),
        (3, 3001, &[0, 1, 2, 3, 4]),
        (4, 30_005, &[]),
        (5, 30_006, &[10]),
        (6, 32_000, &[]),
    ] {
        let next = batch(&artifact, sq, at, &[b"\x84\x19\x03\x02\x00\x40\x01"]);
        let next = verified(&host, &next);
        let changes = state.apply(&next, Clock::Device, Some(&schedule)).unwrap();
        assert_eq!(
            changes
                .lost
                .iter()
                .map(|sample| sample.index)
                .collect::<Vec<_>>(),
            expected
        );
        for sample in changes.lost {
            assert_eq!(sample.sparse(), (sample.index, 0, None, 5));
        }
        assert_eq!(changes.alarms, []);
        let Snapshot::Status(report) = snapshot(&host, "hb") else {
            panic!()
        };
        assert_eq!(
            matches!(
                state.current(Rule::Fault, Some(report)),
                Some(Current::Unknown(_))
            ),
            at > 30_005
        );
        assert_eq!(
            matches!(
                state.current(Rule::LowCharge, Some(report)),
                Some(Current::Unknown(_))
            ),
            at > 3000
        );
        assert_eq!(unknown.apply(&next, Clock::Device, None).unwrap().lost, []);
    }
    let recovered = batch(&artifact, 7, 33_000, &[&battery_frame(0, 39, 3)]);
    let recovery = state
        .apply(&verified(&host, &recovered), Clock::Device, Some(&schedule))
        .unwrap();
    assert_eq!(recovery.alarms, []);
    let again = batch(&artifact, 8, 36_001, &[b"\x84\x19\x03\x02\x00\x40\x01"]);
    let changes = state
        .apply(&verified(&host, &again), Clock::Device, Some(&schedule))
        .unwrap();
    assert_eq!(changes.lost.len(), 5);
}

#[test]
fn bus_faults_and_offline_reports_mask_without_clearing_equipment() {
    use fleetiq_canrover::{Snapshot, battery::equipment::Current};
    let artifact = battery();
    let host = super::super::profile(&artifact);
    let mut state = Equipment::new(&host);
    let input = batch(&artifact, 1, 0, &[&battery_frame(0, 39, 0)]);
    let effects = state
        .apply(&verified(&host, &input), Clock::Device, None)
        .unwrap();
    let open = &effects.alarms[0];
    let status = |name| {
        let Snapshot::Status(report) = snapshot(&host, name) else {
            panic!()
        };
        report
    };
    let fault = |bus| {
        let mut bytes = b"\xacab\x01aq\xa3ae\x82\x00\x02at\x82\x00\x02cpct\x00bcn\x01bevbhbbhb\x18\x3cbmtfstatusbpv\x82\x01\x00bsthdegradedbup\x03calm\x81\x84mcan.no_framescdev\x01".to_vec();
        bytes.push(bus);
        bytes.extend(b"cdidjCR1-000017cwhy\x81mcan.no_frames");
        let Snapshot::Status(report) = host
            .snapshot("fms/v1/demo/dev/CR1-000017/status", &bytes)
            .unwrap()
        else {
            panic!()
        };
        report
    };
    for report in [
        None,
        Some(status("will")),
        Some(status("shutdown")),
        Some(fault(0)),
    ] {
        assert_eq!(
            state.current(Rule::LowCharge, report),
            Some(Current::Unknown(open))
        );
        assert_eq!(state.current(Rule::Fault, report), None);
    }
    for report in [status("hb"), status("change"), fault(1)] {
        assert_eq!(
            state.current(Rule::LowCharge, Some(report)),
            Some(Current::Active(open))
        );
    }
}

#[test]
fn late_clear_inside_a_completed_episode_cannot_repeat_it_or_close_a_new_one() {
    let artifact = battery();
    let host = super::super::profile(&artifact);
    let mut state = Equipment::new(&host);
    let now = batch(
        &artifact,
        4,
        0,
        &[
            &battery_frame(0, 39, 0),
            &battery_frame(4, 38, 0),
            &battery_frame(6, 44, 0),
            &battery_frame(8, 39, 0),
        ],
    );
    let first = state
        .apply(&verified(&host, &now), Clock::Device, None)
        .unwrap();
    assert_eq!(first.alarms.len(), 3);
    let late = historical(batch(&artifact, 1, 2, &[&battery_frame(0, 44, 0)]));
    let changes = state
        .apply(&history(&host, &late), Clock::Device, None)
        .unwrap();
    assert_eq!(changes.alarms, []);
    let last = batch(&artifact, 5, 10, &[&battery_frame(0, 44, 0)]);
    let cleared = state
        .apply(&verified(&host, &last), Clock::Device, None)
        .unwrap();
    assert_eq!(cleared.alarms.len(), 1);
    assert_eq!(
        (cleared.alarms[0].aid, cleared.alarms[0].transition),
        (2, Transition::Cleared)
    );
}

#[test]
fn short_or_invalid_returns_do_not_revalidate_a_stale_alarm_or_invent_loss() {
    let artifact = battery();
    let host = super::super::profile(&artifact);
    let schedule = schedule(&host);
    let fleetiq_canrover::Snapshot::Status(report) = snapshot(&host, "hb") else {
        panic!()
    };
    let mut state = Equipment::new(&host);
    let first = batch(&artifact, 1, 0, &[&battery_frame(0, 39, 3)]);
    let first = verified(&host, &first);
    let mut other = super::super::profile(&artifact);
    other.did = "CR1-000018";
    assert_eq!(
        Equipment::new(&other).apply(&first, Clock::Device, None),
        Err(fleetiq_canrover::battery::equipment::Error::Scope)
    );
    let opens = state.apply(&first, Clock::Device, Some(&schedule)).unwrap();
    let active = &opens.alarms[0];
    for (sq, at, frame) in [
        (2, 3001, b"\x84\x19\x03\x01\x00\x40\x01".as_slice()),
        (3, 4000, &battery_frame(0, 254, 3)),
        (4, 5000, &battery_frame(0, 39, 3)),
    ] {
        let next = batch(&artifact, sq, at, &[frame]);
        let changes = state
            .apply(&verified(&host, &next), Clock::Device, Some(&schedule))
            .unwrap();
        assert_eq!(changes, Changes::default());
        let expected = if sq == 4 {
            Current::Active(active)
        } else {
            Current::Unknown(active)
        };
        assert_eq!(state.current(Rule::LowCharge, Some(report)), Some(expected));
    }
}

#[test]
fn separate_backlog_batches_do_not_move_a_current_alarm_across_a_clear() {
    let artifact = battery();
    let host = super::super::profile(&artifact);
    for boot in [1, 2] {
        let mut state = Equipment::new(&host);
        let mut live = batch(&artifact, 6, 100, &[&battery_frame(0, 39, 0)]);
        live.unread[3] = boot; // The T sequence normally continues across reboot.
        let opened = state
            .apply(&verified(&host, &live), Clock::Device, None)
            .unwrap();
        let past = historical(batch(&artifact, 4, 50, &[&battery_frame(0, 38, 0)]));
        let pending = state
            .apply(&history(&host, &past), Clock::Device, None)
            .unwrap();
        assert_eq!(pending.alarms, []);
        let end = historical(batch(&artifact, 5, 51, &[&battery_frame(0, 44, 0)]));
        let pair = state
            .apply(&history(&host, &end), Clock::Device, None)
            .unwrap();
        assert_eq!(
            pair.alarms
                .iter()
                .map(|a| (a.at_ms - BASE, a.aid, a.history, a.transition))
                .collect::<Vec<_>>(),
            [
                (50, 2, true, Transition::Active),
                (51, 2, true, Transition::Cleared),
            ]
        );
        assert_eq!(
            state.current(Rule::LowCharge, None),
            Some(Current::Unknown(&opened.alarms[0]))
        );
    }
}

#[test]
fn live_hysteresis_band_confirms_an_earlier_low_without_opening_one_by_itself() {
    let artifact = battery();
    let host = super::super::profile(&artifact);
    let start = historical(batch(&artifact, 1, 0, &[&battery_frame(0, 39, 0)]));
    let hold = batch(&artifact, 2, 100, &[&battery_frame(0, 43, 0)]);
    let low = history(&host, &start);
    let band = verified(&host, &hold);
    for order in [[&low, &band], [&band, &low]] {
        let mut state = Equipment::new(&host);
        let [first, second] = order;
        assert_eq!(
            state.apply(first, Clock::Device, None).unwrap(),
            Changes::default()
        );
        let next = state.apply(second, Clock::Device, None).unwrap();
        assert_eq!(next.alarms.len(), 1);
        let alarm = &next.alarms[0];
        assert_eq!(
            (alarm.at_ms, alarm.history, alarm.transition),
            (BASE, false, Transition::Active)
        );
    }
}

#[test]
fn clipped_estimates_preserve_monotonic_order_even_when_utc_reverses() {
    let artifact = battery();
    let host = super::super::profile(&artifact);
    let mut state = Equipment::new(&host);
    let clock = Clock::Estimated {
        lo_ms: BASE,
        hi_ms: BASE + 100,
    };
    for (sq, m0, frames) in [
        (1, 120, b"\x81\x84\x19\x04\x04\x00\x41\x04\x01".as_slice()),
        (
            2,
            150,
            b"\x82\x84\x19\x04\x04\x00\x41\x03\x01\x84\x19\x03\x01\x0a\x40\x01",
        ),
    ] {
        let bytes = super::super::replace(
            &super::publication(frames),
            b"bm0\x00",
            &[b'b', b'm', b'0', 24, m0],
        );
        let raw = super::super::replace(&bytes, b"bsq\x00", &[b'b', b's', b'q', sq]);
        let next = historical(request(&artifact, &raw));
        let changes = state.apply(&history(&host, &next), clock, None).unwrap();
        if sq == 1 {
            assert_eq!(changes.alarms, []);
        } else {
            assert_eq!(
                changes
                    .alarms
                    .iter()
                    .map(|a| (a.at_ms - BASE, a.aid, a.history, a.transition))
                    .collect::<Vec<_>>(),
                [
                    (100, 1, true, Transition::Active),
                    (90, 1, true, Transition::Cleared),
                ]
            );
        }
    }
}

#[test]
fn visibility_follows_latest_measurement_and_device_batch_while_loss_uses_identifier_time() {
    let artifact = battery();
    let host = super::super::profile(&artifact);
    let schedule = schedule(&host);
    let fleetiq_canrover::Snapshot::Status(report) = snapshot(&host, "hb") else {
        panic!()
    };
    let mut state = Equipment::new(&host);
    let first = batch(
        &artifact,
        1,
        0,
        &[&battery_frame(0, 39, 0), &battery_frame(10, 254, 0)],
    );
    let opened = state
        .apply(&verified(&host, &first), Clock::Device, Some(&schedule))
        .unwrap();
    let active = &opened.alarms[0];
    let other = b"\x84\x19\x03\x02\x00\x40\x01";
    let overlap = batch(&artifact, 2, 5, &[&battery_frame(0, 39, 0)]);
    let effects = state
        .apply(&verified(&host, &overlap), Clock::Device, Some(&schedule))
        .unwrap();
    assert_eq!(effects, Changes::default());
    assert_eq!(
        state.current(Rule::LowCharge, Some(report)),
        Some(Current::Unknown(active))
    );
    for (sq, at, frame) in [
        (4, 2500, other.as_slice()),
        (3, 2000, &battery_frame(0, 39, 0)),
        (5, 3011, other),
    ] {
        let input = batch(&artifact, sq, at, &[frame]);
        let result = state
            .apply(&verified(&host, &input), Clock::Device, Some(&schedule))
            .unwrap();
        assert_eq!(result, Changes::default());
    }
    assert_eq!(
        state.current(Rule::LowCharge, Some(report)),
        Some(Current::Active(active))
    );
    let mut position = b"\xa7ab\x01bmtctlmbpv\x82\x01\x00bsq\x06bt0\x1b".to_vec();
    position.extend((BASE + 5001).to_be_bytes());
    position.extend(b"btq\xa2cage\x01csrcdgnsscpos\xa1cfix\x00");
    let input = request(&artifact, &position);
    let result = state
        .apply(&verified(&host, &input), Clock::Device, Some(&schedule))
        .unwrap();
    assert_eq!(result, Changes::default());
    assert_eq!(
        state.current(Rule::LowCharge, Some(report)),
        Some(Current::Unknown(active))
    );
    let absent = batch(&artifact, 7, 5002, &[other]);
    let result = state
        .apply(&verified(&host, &absent), Clock::Device, Some(&schedule))
        .unwrap();
    assert_eq!(result.lost.len(), 5);
}

#[test]
fn sparse_loss_overflow_does_not_consume_the_loss_or_claim_the_batch() {
    use fleetiq_canrover::battery::equipment::Error;
    let artifact = battery();
    let mut host = super::super::profile(&artifact);
    host.max_payload = 16_384;
    let schedule = schedule(&host);
    let mut state = Equipment::new(&host);
    let first = batch(&artifact, 1, 0, &[b"\x84\x19\x04\x04\x00\x41\x04\x01"]);
    let open = state
        .apply(&verified(&host, &first), Clock::Device, Some(&schedule))
        .unwrap();
    let mut full = batch(&artifact, 2, 30_001, &[]);
    let mut frames = vec![0x98, 240];
    frames.extend(battery_frame(0, 39, 3).repeat(240));
    full.unread = super::super::replace(&full.unread, &[0x80], &frames);
    let evidence = verified(&host, &full);
    assert_eq!(evidence.samples().len(), 1200);
    assert_eq!(
        state.apply(&evidence, Clock::Device, Some(&schedule)),
        Err(Error::Capacity)
    );
    assert_eq!(
        state.current(Rule::Fault, None),
        Some(Current::Unknown(&open.alarms[0]))
    );
    let fits = batch(&artifact, 2, 30_001, &[&battery_frame(0, 39, 0)]);
    let result = state
        .apply(&verified(&host, &fits), Clock::Device, Some(&schedule))
        .unwrap();
    assert_eq!(result.lost.len(), 1);
    assert_eq!(result.lost[0].index, 10);
    assert_eq!(result.alarms[0].aid, 2);
}

#[test]
fn a_missing_position_cannot_hide_a_later_live_activation_or_clear() {
    let artifact = battery();
    let host = super::super::profile(&artifact);
    let inputs = [
        historical(batch(&artifact, 1, 10, &[&battery_frame(0, 38, 0)])),
        batch(&artifact, 3, 30, &[&battery_frame(0, 43, 0)]),
        batch(&artifact, 4, 40, &[&battery_frame(0, 39, 0)]),
        batch(&artifact, 5, 50, &[&battery_frame(0, 44, 0)]),
    ];
    let [old, band, low, clear] = &inputs;
    let old = history(&host, old);
    let band = verified(&host, band);
    let low = verified(&host, low);
    let clear = verified(&host, clear);
    for order in [[&old, &band, &low, &clear], [&band, &low, &old, &clear]] {
        let mut state = Equipment::new(&host);
        let mut timeline = Vec::new();
        for input in order {
            let changes = state.apply(input, Clock::Device, None).unwrap();
            timeline.extend(
                changes
                    .alarms
                    .into_iter()
                    .map(|a| (a.at_ms - BASE, a.aid, a.history, a.transition)),
            );
        }
        assert_eq!(
            timeline,
            [
                (40, 1, false, Transition::Active),
                (50, 1, false, Transition::Cleared)
            ]
        );
        assert_eq!(state.current(Rule::LowCharge, None), None);
    }
}

#[test]
fn an_anchor_arriving_between_batches_cannot_reverse_the_boot_clock() {
    let artifact = battery();
    let host = super::super::profile(&artifact);
    let mut state = Equipment::new(&host);
    let fault = super::publication(b"\x81\x84\x19\x04\x04\x00\x41\x04\x01");
    let fault = super::super::replace(&fault, b"bm0\x00", b"bm0\x18\x64");
    let newest = request(
        &artifact,
        &super::super::replace(&fault, b"bsq\x00", b"bsq\x02"),
    );
    let opened = state
        .apply(
            &verified(&host, &newest),
            Clock::Estimated {
                lo_ms: BASE,
                hi_ms: BASE + 200,
            },
            None,
        )
        .unwrap();
    let clear = super::publication(b"\x81\x84\x19\x04\x04\x00\x41\x03\x01");
    let clear = super::super::replace(&clear, b"bm0\x00", b"bm0\x18\x32");
    let old = historical(request(
        &artifact,
        &super::super::replace(&clear, b"bsq\x00", b"bsq\x01"),
    ));
    let earlier = state
        .apply(
            &history(&host, &old),
            Clock::Anchored {
                t0_ms: BASE + 50,
                anchor_sequence: 4,
            },
            None,
        )
        .unwrap();
    assert_eq!(earlier, Changes::default());
    assert_eq!(
        state.current(Rule::Fault, None),
        Some(Current::Unknown(&opened.alarms[0]))
    );
}

#[test]
fn out_of_order_backlog_keeps_both_complete_episodes() {
    let artifact = battery();
    let host = super::super::profile(&artifact);
    let mut state = Equipment::new(&host);
    let mut timeline = Vec::new();
    for (sq, soc) in [(1, 38), (4, 44), (2, 44), (3, 39)] {
        let next = historical(batch(
            &artifact,
            sq,
            u64::from(sq),
            &[&battery_frame(0, soc, 0)],
        ));
        let changes = state
            .apply(&history(&host, &next), Clock::Device, None)
            .unwrap();
        timeline.extend(
            changes
                .alarms
                .into_iter()
                .map(|a| (a.at_ms - BASE, a.aid, a.history, a.transition)),
        );
    }
    assert_eq!(
        timeline,
        [
            (1, 1, true, Transition::Active),
            (2, 1, true, Transition::Cleared),
            (3, 2, true, Transition::Active),
            (4, 2, true, Transition::Cleared),
        ]
    );
}

#[test]
fn a_completed_interval_discovered_after_a_live_hold_is_only_history() {
    let artifact = battery();
    let host = super::super::profile(&artifact);
    let mut state = Equipment::new(&host);
    let recent = batch(
        &artifact,
        3,
        100,
        &[&battery_frame(0, 42, 0), &battery_frame(1, 44, 0)],
    );
    assert_eq!(
        state
            .apply(&verified(&host, &recent), Clock::Device, None)
            .unwrap(),
        Changes::default()
    );
    let old = historical(batch(&artifact, 2, 50, &[&battery_frame(0, 39, 0)]));
    let changes = state
        .apply(&history(&host, &old), Clock::Device, None)
        .unwrap();
    assert_eq!(changes.alarms.len(), 2);
    assert!(
        changes
            .alarms
            .iter()
            .all(|alarm| alarm.history && alarm.aid == 1)
    );
    assert_eq!(state.current(Rule::LowCharge, None), None);
}

#[test]
fn only_a_verified_diagnostic_can_fill_a_non_measurement_position_in_the_t_sequence() {
    use super::super::{hex, replace, vectors};
    use fleetiq_canrover::battery::equipment::Error;
    let artifact = battery();
    let host = super::super::profile(&artifact);
    let mut state = Equipment::new(&host);
    let now = batch(&artifact, 3, 100, &[&battery_frame(0, 38, 0)]);
    let opened = state
        .apply(&verified(&host, &now), Clock::Device, None)
        .unwrap();
    let old = historical(batch(&artifact, 1, 50, &[&battery_frame(0, 39, 0)]));
    assert_eq!(
        state
            .apply(&history(&host, &old), Clock::Device, None)
            .unwrap(),
        Changes::default()
    );
    let examples = vectors();
    let record = |name| {
        hex(&examples["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == name)
            .unwrap()["publish_cbor_hex"])
    };
    let application = super::super::super::build_profile(
        "fleetiq-canrover",
        "fleetiq_canrover.wasm",
        "target/application-guest",
        &["--features", "application-records"],
    );
    let application_host = super::super::profile(&application);
    let device = request(&application, &record("E2-alarm"));
    let alarm = application_host
        .validate_live(
            "fms/v1/demo/dev/CR1-000017/alm",
            &device,
            serde_json::from_value(live(&device)).unwrap(),
        )
        .unwrap();
    assert_eq!(state.include_diagnostic(&alarm), Err(Error::Scope));
    let bytes = replace(
        &replace(&record("T5-diagnostics"), b"ab\x19\x01\x9c", b"ab\x01"),
        b"bsq\x19C(",
        b"bsq\x02",
    );
    let input = request(&application, &bytes);
    let diag = application_host
        .validate_live(
            "fms/v1/demo/dev/CR1-000017/diag",
            &input,
            serde_json::from_value(live(&input)).unwrap(),
        )
        .unwrap();
    let corrected = state.include_diagnostic(&diag).unwrap();
    assert_eq!(corrected.alarms.len(), 1);
    assert_eq!(
        (corrected.alarms[0].at_ms, corrected.alarms[0].aid),
        (BASE + 50, opened.alarms[0].aid)
    );
    assert_eq!(state.include_diagnostic(&diag), Ok(Changes::default()));
    let other = batch(&artifact, 2, 80, &[&battery_frame(0, 44, 0)]);
    assert_eq!(
        state.apply(&verified(&host, &other), Clock::Device, None),
        Err(Error::Conflict)
    );
}
