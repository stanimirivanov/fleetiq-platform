use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const DATA: &str = include_str!("../../../../contracts/fleetiq-tcp/v2/requirements.json");
const SPEC: &str = include_str!(
    "../../../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/SPECIFICATION.md"
);
const INDEX: &str = include_str!(
    "../../../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/index.json"
);

#[test]
fn companion_covers_the_frozen_contract() {
    validate(&serde_json::from_str(DATA).unwrap()).unwrap();
}

#[test]
fn incomplete_or_conflicting_claims_fail_closed() {
    let original: Value = serde_json::from_str(DATA).unwrap();
    for (pointer, value, reason) in [
        ("/sources/0/clauses/0/id", Value::Null, "missing ID"),
        (
            "/sources/0/clauses/0/id",
            original["sources"][0]["clauses"][3]["id"].clone(),
            "duplicate ID",
        ),
        (
            "/sources/0/clauses/3/disposition",
            json!("index"),
            "disposition",
        ),
        ("/sources/0/profile", json!("UNKNOWN"), "profile"),
        ("/sources/0/check", json!("UNKNOWN"), "section"),
        ("/sources/0/line", json!(44), "source"),
        ("/sources/0/clauses/0/end", json!(9999), "range"),
        ("/anchors/0/sources/0", json!("unknown"), "anchor"),
        ("/checks/0/suites/0", json!("missing"), "suite"),
        ("/profiles/0/selection", json!("Optional"), "baseline"),
        (
            "/profiles/0/dependencies",
            json!(["SOFTWARE"]),
            "dependency",
        ),
        ("/profiles/10/dependencies", json!(["CORE"]), "baseline"),
        (
            "/sources/0/clauses/0/id",
            json!("FIQ-R-FFFFFFFFFFFF"),
            "review",
        ),
    ] {
        let mut candidate = original.clone();
        *candidate.pointer_mut(pointer).unwrap() = value;
        let error = validate(&candidate).unwrap_err();
        assert!(error.contains(reason), "{pointer}: {error}");
    }
}

type Check<T> = Result<T, String>;

fn entries<'a>(item: &'a Value, key: &str) -> Check<&'a [Value]> {
    item[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("missing array {key}"))
}

fn register<'a>(ids: &mut BTreeSet<&'a str>, item: &'a Value) -> Check<&'a str> {
    let id = item["id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("missing ID")?;
    if !ids.insert(id) {
        return Err(format!("duplicate ID {id}"));
    }
    Ok(id)
}

fn profiles<'a>(data: &'a Value, ids: &mut BTreeSet<&'a str>) -> Check<BTreeSet<&'a str>> {
    // Dependencies precede consumers. This also rejects cycles without recursive traversal.
    let mut known = BTreeSet::new();
    let baseline = BTreeSet::from([
        "CORE",
        "RAW-CAN",
        "DURABLE-DELIVERY",
        "EVENTS",
        "SNAPSHOTS",
        "DIAGNOSTICS",
    ]);
    for profile in entries(data, "profiles")? {
        let id = register(ids, profile)?;
        let mut deps = BTreeSet::new();
        for dependency in entries(profile, "dependencies")? {
            let dep = dependency.as_str().ok_or("invalid dependency")?;
            if !known.contains(dep) || !deps.insert(dep) {
                return Err(format!("{id}: invalid dependency {dep}"));
            }
        }
        if id == "SOFTWARE" && deps != baseline {
            return Err("incomplete software baseline".into());
        }
        if (baseline.contains(id) || id == "SOFTWARE")
            && (profile["selection"] != "Required" || profile["applicability"] != "baseline")
        {
            return Err(format!("excluded baseline {id}"));
        }
        known.insert(id);
    }
    if !known.contains("SOFTWARE") {
        return Err("missing software baseline".into());
    }
    Ok(known)
}

// The frozen Markdown has one physical line per paragraph, field row or layout line.
fn source_lines() -> BTreeMap<usize, (&'static str, &'static str)> {
    let mut lines = SPEC.lines().enumerate().peekable();
    let mut section = "";
    let mut expected = BTreeMap::new();
    while let Some((index, line)) = lines.next() {
        if line.starts_with('#') {
            if let Some(number) = line
                .split_whitespace()
                .nth(1)
                .filter(|s| s.starts_with(|c: char| c.is_ascii_digit()))
            {
                section = number.trim_end_matches('.');
            }
        } else if !section.is_empty()
            && !line.trim().is_empty()
            && !line.starts_with("```")
            && !line.starts_with("|---")
            && !lines
                .peek()
                .is_some_and(|(_, next)| next.starts_with("|---"))
        {
            expected.insert(index + 1, (section, line));
        }
    }
    expected
}

fn clauses<'a>(row: &'a Value, text: &str, ids: &mut BTreeSet<&'a str>) -> Check<()> {
    let mut start = 0;
    for clause in entries(row, "clauses")? {
        let id = register(ids, clause)?;
        let end = clause["end"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or("missing range")?;
        if end <= start || text.get(start..end).is_none() {
            return Err(format!("{id}: invalid range"));
        }
        let expected = match clause["strength"].as_str() {
            Some("required") => "enforce",
            Some("recommended") => "advise",
            Some("permitted") => "allow",
            Some("context") => "index",
            Some("example") => "illustrate",
            _ => return Err(format!("{id}: unknown strength")),
        };
        if clause["disposition"] != expected {
            return Err(format!("{id}: conflicting disposition"));
        }
        start = end;
    }
    if start != text.len() {
        return Err(format!("incomplete range for {}", row["id"]));
    }
    Ok(())
}

fn validate(data: &Value) -> Check<()> {
    let mut ids = BTreeSet::new();
    let known = profiles(data, &mut ids)?;
    let index: Value = serde_json::from_str(INDEX).unwrap();
    let suites = index["suites"].as_object().unwrap();
    let mut covered = BTreeSet::new();
    let mut checks = BTreeMap::new();
    for check in entries(data, "checks")? {
        let id = register(&mut ids, check)?;
        for suite in entries(check, "suites")? {
            let name = suite.as_str().ok_or("invalid suite")?;
            if !suites.contains_key(name) {
                return Err(format!("{id}: unknown suite {name}"));
            }
            covered.insert(name);
        }
        checks.insert(id, &check["section"]);
    }
    if covered.len() != 18 || suites.len() != 18 {
        return Err("incomplete suite coverage".into());
    }
    let mut expected = source_lines();
    let mut sources = BTreeMap::new();
    let mut used = BTreeSet::new();
    for row in entries(data, "sources")? {
        let id = register(&mut ids, row)?;
        let line = row["line"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or("missing source")?;
        let (section, text) = expected
            .remove(&line)
            .ok_or_else(|| format!("unexpected source {line}"))?;
        let check = row["check"].as_str().ok_or("missing section check")?;
        if checks
            .get(check)
            .is_none_or(|value| value.as_str() != Some(section))
        {
            return Err(format!("{id}: wrong section check"));
        }
        used.insert(check);
        if !known.contains(row["profile"].as_str().ok_or("missing profile")?) {
            return Err(format!("{id}: unknown profile"));
        }
        clauses(row, text, &mut ids)?;
        sources.insert(id, check);
    }
    if !expected.is_empty() || used.len() != checks.len() {
        return Err(format!("missing source lines {:?}", expected.keys()));
    }
    for anchor in entries(data, "anchors")? {
        let id = register(&mut ids, anchor)?;
        for source in entries(anchor, "sources")? {
            let key = source.as_str().ok_or("missing anchor source")?;
            if sources
                .get(key)
                .is_none_or(|check| anchor["check"] != *check)
            {
                return Err(format!("{id}: broken anchor {key}"));
            }
        }
    }
    // A well-formed replacement ID or a coordinated weakening still requires explicit review.
    let schema: Value = serde_json::from_str(include_str!(
        "../../../../contracts/fleetiq-tcp/v2/requirements.schema.json"
    ))
    .unwrap();
    let digest = super::sha256(&serde_json::to_vec(&(schema, data)).unwrap());
    if digest != "ed074c79d2f133ea05180551babf92dfadda78e8375936860725ce1e163249f3" {
        return Err(format!("unreviewed companion {digest}"));
    }
    Ok(())
}
