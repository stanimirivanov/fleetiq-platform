use super::{Phase, Preflight, Value, bytes, preflight};
use fleetiq_protocol_host::record::{
    expected_packet,
    telemetry::{Item, event::Kind},
};

fn items(packet: &[u8]) -> Vec<Item<'_>> {
    let Preflight::Ready(checked) = preflight(packet, Phase::Authorized) else {
        panic!()
    };
    checked
        .persistent(&expected_packet(packet).unwrap())
        .unwrap()
}

fn check(name: &str, case: &Value) {
    let packet = bytes(case);
    if packet[10] != 0x11 {
        return;
    }
    let expected = case["expected"].as_str().unwrap();
    if expected == "close_without_receipt" {
        assert!(
            matches!(preflight(&packet, Phase::Authorized), Preflight::Close),
            "{name}"
        );
        return;
    }
    for (index, item) in items(&packet).into_iter().enumerate() {
        // A changed retry is structurally valid. Only custody knows the winner.
        let valid = match expected {
            "accepted" | "durable" | "quarantine_conflict" => true,
            "quarantined" => name == "identity_conflict",
            "mixed" => case["item_outcomes"][index] == "ACCEPTED",
            _ => panic!("{name}"),
        };
        assert_eq!(item.decode_event(0).is_ok(), valid, "{name} member {index}");
        assert!(item.decode().is_err());
    }
}

#[test]
fn event_alarm_and_backpressure_vectors() {
    for case in vectors!("event.json")["cases"].as_array().unwrap() {
        let mut record = case.clone();
        record["hex"] = case["packet_hex"].clone();
        check(case["name"].as_str().unwrap(), &record);
    }
    for (name, case) in vectors!("alarm.json")["packets"].as_object().unwrap() {
        check(name, case);
    }
    for case in vectors!("backpressure.json")["cases"].as_array().unwrap() {
        check(case["name"].as_str().unwrap(), case);
    }
}

#[test]
fn previous_period_clear_can_reference_a_larger_sequence() {
    let packet = bytes(&vectors!("alarm.json")["packets"]["clear_future"]);
    let item = items(&packet)[0];
    assert!(item.decode_event(40).is_err());
    let event = item.decode_event(41).unwrap();
    let Kind::Alarm(clear) = event.kind else {
        panic!()
    };
    assert!(!clear.active);
    assert_eq!((clear.activation.boot, clear.activation.sequence), (40, 56));
}

#[test]
fn losses_retain_units_clock_and_uncertainty() {
    let suite = vectors!("backpressure.json");
    let packet = |name| {
        bytes(
            suite["cases"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["name"] == name)
                .unwrap(),
        )
    };
    for (name, expected) in [("sparse", Some(2)), ("unknown_drop_count", None)] {
        let data = packet(name);
        let Kind::Dropped { range, count, .. } = items(&data)[0].decode_event(0).unwrap().kind
        else {
            panic!()
        };
        assert_eq!(range, 100..=105);
        assert_eq!(count.map(std::num::NonZeroU32::get), expected);
    }
    let data = packet("slot_loss");
    let event = items(&data)[0].decode_event(0).unwrap();
    assert_eq!((event.item.identity().boot, event.age_s), (7, Some(2)));
    let Kind::Prequeue(loss) = event.kind else {
        panic!()
    };
    assert_eq!(
        (loss.scope, loss.reason, loss.source),
        (0, 1, Some((1, 17)))
    );
    let data = packet("rx_unknown");
    let Kind::CanLoss(loss) = items(&data)[0].decode_event(0).unwrap().kind else {
        panic!()
    };
    assert!(loss.count.is_none());
}
