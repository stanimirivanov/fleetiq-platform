//! Hegel 0.54.7 exposes resolved settings only through Debug and generation
//! totals only in the per-phase statistics. Reject ambiguous or missing records.
use serde_json::{Value, json};

fn settings(line: &str, seed: u32) -> bool {
    let Some(fields) = line
        .strip_prefix("Hegel exploration Settings { ")
        .and_then(|s| s.strip_suffix(" }"))
    else {
        return false;
    };
    let fields = format!(", {fields}, ");
    let seed = format!("seed: Some({seed})");
    [
        "test_cases: 256",
        &seed,
        "database: Disabled",
        "nondeterminism_strictness: Error",
        "phases: [Generate, Target, Shrink]",
        "print_blob: true",
        "backend: Default",
        "show_statistics: true",
    ]
    .iter()
    .all(|wanted| {
        let key = wanted.split_once(':').map_or("", |(key, _)| key);
        fields.matches(&format!(", {key}: ")).count() == 1
            && fields.contains(&format!(", {wanted}, "))
    })
}

fn counts(line: &str) -> Option<(u32, u32)> {
    let (passing, rest) = line.trim().strip_prefix("- ")?.split_once(" passing, ")?;
    let (failing, invalid) = rest.split_once(" failing, and ")?;
    invalid
        .strip_suffix(" invalid test cases")?
        .parse::<u32>()
        .ok()?;
    Some((passing.parse().ok()?, failing.parse().ok()?))
}

fn blob(line: &str) -> Option<&str> {
    let value = line
        .trim()
        .strip_prefix("#[hegel::reproduce_failure(\"")?
        .strip_suffix("\")]")?;
    let data = value.trim_end_matches('=');
    ((1..=8192).contains(&data.len())
        && value.len() - data.len() <= 2
        && data
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/')))
    .then_some(value)
}

pub(super) fn property(output: &str, seed: u32) -> Value {
    let verified = output
        .lines()
        .next()
        .is_some_and(|line| settings(line, seed));
    let mut generation = false;
    let mut totals = None;
    let mut valid = true;
    for line in output.lines().map(str::trim) {
        if line.starts_with("- during ") {
            generation = line.starts_with("- during generate phase (");
        }
        if generation && let Some(count) = counts(line) {
            valid &= totals.replace(count).is_none();
        }
    }
    let ok = verified
        && valid
        && totals == Some((256, 0))
        && output
            .trim_end()
            .ends_with("- Stopped because settings.test_cases=256\nok");
    let mut result =
        json!({"ok":ok,"settings_verified":verified,"passing":totals.map_or(0,|(n,_)|n)});
    if let Some(value) = output.lines().find_map(blob)
        && let Some(map) = result.as_object_mut()
    {
        map.insert("reproduce_failure".into(), json!(value));
    }
    result
}
