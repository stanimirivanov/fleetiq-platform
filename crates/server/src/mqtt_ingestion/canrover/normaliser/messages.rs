//! Version 1 outbox data, before transport encoding. Preserve decimal
//! coefficients and exact source CBOR independently of JSON number limits.
use super::{Denied, MqttAuthorizationError, Resolution};
use fleetiq_canrover::{
    BatteryEvidence, TelemetryDelivery,
    battery::{
        self,
        equipment::{Alarm, CanId, Changes, Current, Equipment, Rule, TimeQuality, Transition},
    },
};
use fleetiq_domain::UnixTimeMillis;
use serde_json::{Value, json};

fn number(value: &battery::Value) -> Value {
    match value {
        battery::Value::Integer(n) => json!(n),
        battery::Value::Decimal(text) => json!(text),
    }
}

fn quality(q: TimeQuality) -> Value {
    match q {
        TimeQuality::Gnss(age) => json!({"src": "gnss", "age": age}),
        TimeQuality::Ntp(age) => json!({"src": "ntp", "age": age}),
        TimeQuality::Anchored { anchor_sequence } => json!({"anchor_sequence": anchor_sequence}),
        TimeQuality::Estimated { lo_ms, hi_ms } => json!({"src": "est", "lo": lo_ms, "hi": hi_ms}),
    }
}

pub(super) fn revision(
    batch: &BatteryEvidence<'_>,
    time: &Resolution,
    changes: &Changes,
) -> Result<Value, MqttAuthorizationError> {
    let (source, _, age) = batch.acquisition().map_err(|_| Denied)?;
    let tq = match time.clock()? {
        super::Clock::Device => json!({"src": source, "age": age}),
        super::Clock::Anchored {
            anchor_sequence, ..
        } => quality(TimeQuality::Anchored { anchor_sequence }),
        super::Clock::Estimated { lo_ms, hi_ms } => {
            quality(TimeQuality::Estimated { lo_ms, hi_ms })
        }
    };
    let frames: Vec<_> = batch
        .frames()
        .iter()
        .map(|f| {
            json!({
                "id": f.id, "dt": f.offset_ms, "t": time.t0 + u64::from(f.offset_ms),
                "data": f.data, "n": f.count, "fl": f.flags
            })
        })
        .collect();
    let samples: Vec<_> = batch
        .samples()
        .iter()
        .map(|s| {
            json!({
                "frame": s.frame, "i": s.signal.index, "key": s.signal.key, "unit": s.signal.unit,
                "dt": s.offset_ms, "raw": s.raw,
                "v": s.reading.value().map(number), "q": s.reading.quality()
            })
        })
        .collect();
    let lost: Vec<_> = changes
        .lost
        .iter()
        .map(|s| json!([s.index, 0, null, 5]))
        .collect();
    let key = batch.identity();
    Ok(json!({
        "mt": "tlm", "rev": 1, "b": key.boot(), "sq": key.sequence(),
        "history": batch.delivery() == TelemetryDelivery::History,
        "t0": time.t0, "tq": tq, "pos_cbor": batch.position(),
        "src": battery::SLOT, "bus": battery::BUS, "cat": battery::HASH,
        "frames": frames, "samples": samples, "lost": lost,
    }))
}

fn alarm(a: &Alarm) -> Value {
    let state = match a.transition {
        Transition::Active => "active",
        Transition::Cleared => "cleared",
    };
    json!({
        "mt": "alm", "aid": a.aid, "k": a.rule.key(), "st": state, "by": a.authority(),
        "t": a.at_ms, "tq": quality(a.quality), "src": a.source(), "sev": a.rule.severity(),
        "v": number(&a.value), "history": a.history,
    })
}

pub(super) fn open(equipment: &Equipment<'_>) -> Value {
    // Visibility changes with status. Persist the activation even while
    // unknown, never turn lost contact into a clear.
    Value::Array(
        [
            Rule::LowCharge,
            Rule::TemperatureHigh,
            Rule::TemperatureCritical,
            Rule::Fault,
        ]
        .into_iter()
        .filter_map(|rule| match equipment.current(rule, None)? {
            Current::Active(a) | Current::Unknown(a) => Some(alarm(a)),
        })
        .collect(),
    )
}

pub(super) fn ordered(
    revision: Option<&Value>,
    changes: Changes,
    received: UnixTimeMillis,
    last: Option<i64>,
) -> Result<Vec<Value>, MqttAuthorizationError> {
    let mut messages: Vec<_> = revision
        .into_iter()
        .cloned()
        .chain(changes.alarms.iter().map(alarm))
        .collect();
    // Event identity includes t and bus. Reserve consecutive milliseconds
    // under the device lock even for simultaneous or regressing arrivals.
    let mut previous = last;
    for event in changes.events {
        let at = match previous {
            Some(t) => received.get().max(t.checked_add(1).ok_or(Denied)?),
            None => received.get(),
        };
        if !(1_577_836_800_000..=4_102_444_800_000).contains(&at) {
            return Err(Denied);
        }
        previous = Some(at);
        let ids: Vec<_> = event
            .ids
            .iter()
            .map(|id| match id {
                CanId::Standard(id) => json!({"id": id, "extended": false}),
                CanId::Extended(id) => json!({"id": id, "extended": true}),
            })
            .collect();
        messages.push(json!({
            "mt": "evt", "t": at, "k": event.key(),
            "src": event.source(), "sev": event.severity(),
            "cat": event.catalogue(), "d": {"ids": ids, "bus": event.bus()}
        }));
    }
    Ok(messages)
}
