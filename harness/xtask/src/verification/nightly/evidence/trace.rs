//! Independent first-receipt oracle and closed projection of synthetic observations.
use serde_json::{Map, Value, json};

fn state(input: &Value) -> Value {
    let mut result = Map::new();
    for (field, allowed) in [
        (
            "phase",
            &["initial", "first_parked", "retry_waiting", "committed"][..],
        ),
        ("retry", &["exact", "conflict"]),
        (
            "receipt",
            &[
                "absent",
                "original_at_1000_ms",
                "unexpected_durable_receipt",
            ],
        ),
        (
            "first_result",
            &["pending", "appended", "unexpected_first_receipt"],
        ),
        (
            "retry_result",
            &[
                "pending",
                "appended",
                "already_present",
                "identity_collision",
                "unexpected_retry_receipt",
            ],
        ),
    ] {
        if let Some(value) = input.get(field) {
            result.insert(
                field.to_owned(),
                json!(
                    value
                        .as_str()
                        .filter(|s| allowed.contains(s))
                        .unwrap_or("unexpected")
                ),
            );
        }
    }
    Value::Object(result)
}

fn valid(states: &[Value], retry: &str) -> bool {
    let outcome = if retry == "exact" {
        "already_present"
    } else {
        "identity_collision"
    };
    let phases = ["initial", "first_parked", "retry_waiting", "committed"];
    states.len() == phases.len()
        && states.iter().zip(phases).all(|(s, phase)| {
            s["phase"] == phase
                && s["retry"] == retry
                && if phase == "committed" {
                    s["receipt"] == "original_at_1000_ms"
                        && s["first_result"] == "appended"
                        && s["retry_result"] == outcome
                } else {
                    s["receipt"] == "absent"
                        && s["first_result"] == "pending"
                        && s["retry_result"] == "pending"
                }
        })
}
pub(super) fn case(name: &str, output: &str) -> (&'static str, Value) {
    let kind = match name {
        "first_receipt_trace::replays_contested_exact_first_receipt" => "exact",
        "first_receipt_trace::replays_contested_conflicting_first_receipt" => "conflict",
        _ => "control",
    };
    let retry = if kind == "control" { "exact" } else { kind };
    let mut result = Map::new();
    let mut ok = output.trim_end().lines().next_back() == Some("ok");
    let mut traces = output
        .lines()
        .filter_map(|line| line.strip_prefix("FleetIQ trace "));
    if let Some(record) = traces
        .next()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        && let Some(raw) = record.get("states").and_then(Value::as_array)
        && raw.len() == 4
        && let Some(ms) = record.get("duration_ms").and_then(Value::as_u64)
    {
        let states: Vec<_> = raw.iter().map(state).collect();
        ok &= valid(&states, retry) && traces.next().is_none();
        result.insert("states".into(), Value::Array(states));
        result.insert("duration_ms".into(), json!(ms));
    } else {
        ok = false;
    }
    let mut mismatches = output
        .lines()
        .filter_map(|line| line.strip_prefix("FleetIQ mismatch "));
    if let Some(first) = mismatches.next() {
        if let Ok(m) = serde_json::from_str::<Value>(first)
            && let Some(step) = m
                .get("step")
                .and_then(Value::as_u64)
                .filter(|step| *step < 4)
            && let (Some(expected), Some(observed)) = (m.get("expected"), m.get("observed"))
        {
            let expected = state(expected);
            let observed = state(observed);
            let mut changed = expected.clone();
            if let Some(map) = changed.as_object_mut() {
                map.insert("retry_result".into(), json!("appended"));
            }
            ok &= kind == "control"
                && step == 3
                && result.get("states").and_then(|states| states.get(3)) == Some(&expected)
                && observed == changed
                && mismatches.next().is_none()
                && output.lines().any(|s| s == "FleetIQ control rejected");
            result.insert(
                "mismatch".into(),
                json!({"step":step,"expected":expected,"observed":observed}),
            );
        } else {
            ok = false;
        }
    } else {
        ok &= kind != "control";
    }
    result.insert("ok".into(), json!(ok));
    (kind, Value::Object(result))
}
