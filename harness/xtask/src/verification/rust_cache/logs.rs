//! Extract only known classifications, profiles and numeric counts.

use super::{Interval, Measurement, timestamp};
use regex::Regex;
use serde_json::{Value, json};

pub(super) struct Evidence {
    pub result: &'static str,
    pub profiles: Vec<Value>,
    pub nextest: Option<Value>,
}

pub(super) fn parse(log: &str, restore: &Interval, verify: &Interval) -> Measurement<Evidence> {
    let pattern = |expression: &str| Regex::new(expression).map_err(|_| "Invalid evidence pattern");
    let ansi = pattern(r"\x1b\[[0-?]*[ -/]*[@-~]")?;
    let hit = pattern(r#"Restored from cache key ".*" full match: (true|false)\."#)?;
    let build =
        pattern(r"Finished `(test|dev)` profile .*?target\(s\) in (?:([0-9]+)m )?([0-9.]+)s")?;
    let summary = pattern(
        r"Summary[ \t]+\[[ \t]*([0-9.]+)s\] ([0-9]+) tests run: ([0-9]+) passed, ([0-9]+) skipped",
    )?;
    let mut evidence = Evidence {
        result: "unknown",
        profiles: Vec::new(),
        nextest: None,
    };
    for line in log.lines() {
        let line = ansi.replace_all(line, "");
        let Some((time, text)) = line.split_once(' ') else {
            continue;
        };
        let Some(time) = timestamp(time) else {
            continue;
        };
        // GitHub step boundaries have only whole-second precision.
        if (restore.start..=restore.end).contains(&time) {
            if let Some(fields) = hit.captures(text) {
                evidence.result = if fields.get(1).is_some_and(|v| v.as_str() == "true") {
                    "exact"
                } else {
                    "fallback"
                };
            } else if evidence.result == "unknown" && text.contains("No cache found.") {
                evidence.result = "miss";
            }
        }
        if !(verify.start..=verify.end).contains(&time) {
            continue;
        }
        for fields in build.captures_iter(text) {
            let Some(profile) = fields.get(1) else {
                continue;
            };
            let minutes = fields.get(2).map_or("0", |v| v.as_str());
            let Some(seconds) = fields.get(3) else {
                continue;
            };
            let seconds = decimal(minutes)? * 60.0 + decimal(seconds.as_str())?;
            evidence
                .profiles
                .push(json!({"profile":profile.as_str(),"seconds":seconds}));
        }
        if evidence.nextest.is_none()
            && let Some(fields) = summary.captures(text)
        {
            let (_, [seconds, tests, passed, skipped]) = fields.extract();
            let count = |s: &str| s.parse::<u64>().map_err(|_| "Invalid Nextest count");
            evidence.nextest = Some(json!({"seconds":decimal(seconds)?,"tests":count(tests)?,
                "passed":count(passed)?,"skipped":count(skipped)?}));
        }
    }
    Ok(evidence)
}

fn decimal(s: &str) -> Measurement<f64> {
    s.parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
        .ok_or("Invalid duration")
}
