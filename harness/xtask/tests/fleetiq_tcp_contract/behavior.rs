use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::{fs, path::Path};

fn read(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../contracts/fleetiq-tcp/v2/behavior")
        .join(name);
    serde_json::from_slice(&fs::read(path).expect("portable behavior contract")).unwrap()
}

#[test]
fn round_trip_custody_traces() {
    let cases = read("traces.json");
    let traces = cases.as_object().unwrap();
    assert_eq!(traces.len(), 5);
    for trace in traces.values() {
        replay(trace).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&serde_json::to_vec(trace).unwrap()).unwrap(),
            *trace
        );
    }
}

#[test]
fn shared_rejections() {
    let cases = read("traces.json");
    let invalid = read("rejections.json");
    let patches = invalid.as_array().unwrap();
    assert_eq!(patches.len(), 24);
    for patch in patches {
        let mut trace = cases[patch["case"].as_str().unwrap()].clone();
        let pointer = patch["path"].as_str().unwrap();
        *trace.pointer_mut(pointer).unwrap() = patch["value"].clone();
        assert_eq!(replay(&trace).unwrap_err(), patch["reject"], "{pointer}");
    }
}

type Verdict = Result<(), &'static str>;
const WAIT: u64 = 30_000;
const LIMIT: u64 = 9_007_199_254_740_991;

#[derive(Default, Serialize)]
struct Socket<'a> {
    outstanding: BTreeSet<&'a str>,
    eligible: BTreeSet<&'a str>,
    uncertain: BTreeSet<&'a str>,
    wire: Option<&'a str>,
    deadline_ms: Option<u64>,
}

#[derive(Default)]
struct Store<'a> {
    accepted: BTreeSet<&'a str>,
    released: BTreeSet<&'a str>,
}

impl Store<'_> {
    fn snapshot(&self, socket: &Socket<'_>) -> Value {
        let next = if !self.released.contains("t800") {
            800
        } else if !self.released.contains("t801") {
            801
        } else {
            802
        };
        json!({"durable":{"accepted":self.accepted,"released":self.released,"next_unreleased":next},"volatile":socket})
    }
}

fn number(v: &Value) -> Result<u64, &'static str> {
    v.as_u64().filter(|n| *n <= LIMIT).ok_or("order")
}

fn replay(trace: &Value) -> Verdict {
    let model = read("model.json");
    let schema = read("trace.schema.json");
    let pins = &schema["properties"];
    if trace["version"] != model["version"]
        || trace["pins"] != pins["pins"]["const"]
        || trace["clock"] != pins["clock"]["const"]
    {
        return Err("pins");
    }
    number(&trace["seed"]).map_err(|_| "pins")?;
    let records = BTreeSet::from_iter(match trace["packet"].as_str() {
        Some("batch") => vec!["t800", "t801"],
        Some("t800") => vec!["t800"],
        _ => return Err("packet"),
    });
    let mut store = Store::default();
    let mut socket = Socket {
        outstanding: records.clone(),
        deadline_ms: Some(WAIT),
        ..Socket::default()
    };
    if trace["initial"] != store.snapshot(&socket) {
        return Err("initial");
    }
    let mut previous = None;
    let mut seen = BTreeSet::new();
    for step in trace["steps"]
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or("steps")?
    {
        let id = step["event_id"].as_str().ok_or("order")?;
        if !(1..=48).contains(&id.len())
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err("order");
        }
        let now = number(&step["elapsed_ms"])?;
        let key = (now, number(&step["order"])?, id);
        if !seen.insert(id) || previous.replace(key).is_some_and(|last| last >= key) {
            return Err("order");
        }
        let op = step["transition"].as_str().ok_or("transition")?;
        let rule = model["transitions"].get(op).ok_or("transition")?;
        for field in ["actor", "choice", "assertions"] {
            if step[field].is_null() || step[field] != rule[field] {
                return Err(field);
            }
        }
        let record = step["record"].as_str();
        if op != "restart" && !record.is_some_and(|r| records.contains(r)) {
            return Err("guard");
        }
        if op == "restart" {
            if step.get("record") != Some(&Value::Null) || socket.deadline_ms.is_none() {
                return Err("guard");
            }
            socket = Socket::default();
        } else {
            apply(op, record.ok_or("guard")?, now, &mut store, &mut socket)?;
        }
        if step["expected"] != store.snapshot(&socket) {
            return Err("state");
        }
    }
    Ok(())
}

fn apply<'a>(
    op: &str,
    item: &'a str,
    now: u64,
    store: &mut Store<'a>,
    socket: &mut Socket<'a>,
) -> Verdict {
    if op == "retry" {
        if socket.deadline_ms.is_some() || store.released.contains(item) || now > LIMIT - WAIT {
            return Err("guard");
        }
        socket.outstanding.insert(item);
        socket.deadline_ms = Some(now + WAIT);
        return Ok(());
    }
    if !socket.outstanding.contains(item)
        || socket.deadline_ms.is_none_or(|d| now >= d)
        || socket.uncertain.contains(item)
    {
        return Err("guard");
    }
    match op {
        "commit" | "lose_confirmation" | "lose_write" if !store.accepted.contains(item) => {
            if op != "lose_write" {
                store.accepted.insert(item);
            }
            if op == "commit" {
                socket.eligible.insert(item);
            } else {
                socket.uncertain.insert(item);
            }
        }
        "recover"
            if store.accepted.contains(item)
                && socket.wire != Some(item)
                && !socket.eligible.contains(item) =>
        {
            socket.eligible.insert(item);
        }
        "send" if socket.wire.is_none() && socket.eligible.remove(item) => socket.wire = Some(item),
        "receive" if socket.wire == Some(item) => {
            socket.wire = None;
            store.released.insert(item);
            socket.outstanding.remove(item);
            if socket.outstanding.is_empty() {
                socket.deadline_ms = None;
            }
        }
        _ => return Err("guard"),
    }
    Ok(())
}

#[test]
fn transition_vocabulary_resolves_to_rc3_evidence() {
    let model = read("model.json");
    let cases = read("traces.json");
    let requirements = read("../requirements.json");
    let anchors = requirements["anchors"].as_array().unwrap();
    let delivery = read("../vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/delivery.json");
    let packets = &delivery["packets"];
    let mut batch = packets["batch"]["hex"].as_str().unwrap();
    for item in ["t800", "t801"] {
        let hex = packets[item]["hex"].as_str().unwrap();
        // Skip the twelve-byte packet prefix and repeated count plus CRC.
        let body = hex
            .split_ascii_whitespace()
            .skip(12)
            .take(52)
            .collect::<Vec<_>>()
            .join(" ");
        batch = batch
            .split_once(&body)
            .expect("same bounded item in batch")
            .1;
    }
    let rules = model["transitions"].as_object().unwrap();
    let mut exercised = BTreeSet::new();
    for trace in cases.as_object().unwrap().values() {
        for step in trace["steps"].as_array().unwrap() {
            let op = step["transition"].as_str().unwrap();
            exercised.insert(op);
            let rule = &rules[op];
            assert!(model["actors"].as_array().unwrap().contains(&rule["actor"]));
            assert!(anchors.iter().any(|a| a["id"] == rule["requirement"]));
            for id in step["assertions"].as_array().unwrap() {
                assert!(model["assertions"][id.as_str().unwrap()].is_string());
            }
        }
    }
    assert_eq!(exercised.len(), rules.len());
}

#[test]
fn broken_checkpoint_counterexample_is_rejected_by_replay() {
    let regression = read("../models/counterexample.json");
    let traces = read("traces.json");
    let mut trace = traces[regression["scenario"].as_str().unwrap()].clone();
    let steps = trace["steps"].as_array_mut().unwrap();
    steps.truncate(regression["prefix"].as_array().unwrap().len());
    for (event, expected) in steps.iter().zip(regression["prefix"].as_array().unwrap()) {
        assert_eq!(event["transition"], expected["transition"]);
        assert_eq!(event["record"], expected["record"]);
    }
    assert!(
        steps.last().unwrap()["assertions"]
            .as_array()
            .unwrap()
            .contains(&regression["assertion"])
    );
    replay(&trace).unwrap();
    let cursor = trace
        .pointer_mut(regression["path"].as_str().unwrap())
        .unwrap();
    assert_eq!(*cursor, regression["correct"]);
    *cursor = regression["mutant"].clone();
    assert_eq!(replay(&trace), Err("state"));
}
