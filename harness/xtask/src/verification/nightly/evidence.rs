//! Reconcile independent review, pinned libtest discovery, and serial test outcomes.
//! Never copy test names or arbitrary output from a child into published evidence.
mod hegel;
mod trace;

use serde_json::{Map, Value};
use std::collections::BTreeSet;

const STRICT: &[&str] = &[
    "valid_text_survives_construction_display_and_parsing",
    "limits_count_unicode_scalars_across_width_changes",
    "non_whitespace_controls_are_rejected_at_every_position",
    "blank_text_is_empty_even_when_overlong_or_made_of_controls",
    "whitespace_placement_determines_error_precedence",
];
const AGGREGATE: &[&str] = &[
    "asset_equality_ignores_identifier_order_but_reads_preserve_it",
    "changing_one_identifier_component_changes_the_asset",
    "duplicate_identifier_is_rejected_without_changing_the_asset",
    "device_preserves_endpoint_order_and_fields",
    "duplicate_endpoint_id_is_rejected_without_changing_the_device",
    "asset_type_preserves_property_order_and_exact_versions",
    "duplicate_property_id_is_rejected_without_changing_the_asset_type",
];
const TRACES: &[&str] = &[
    "first_receipt_trace::replays_contested_exact_first_receipt",
    "first_receipt_trace::replays_contested_conflicting_first_receipt",
    "first_receipt_trace::rejects_incorrect_contested_retry_outcome",
];

pub(super) fn evaluate(suite: &str, seed: Option<u32>, listing: &str, body: &str) -> (bool, Value) {
    let reviewed = match suite {
        "strict_text_properties" => STRICT,
        "aggregate_properties" => AGGREGATE,
        "accepted_message_log" => TRACES,
        _ => return (false, Value::Null),
    };
    let expected: BTreeSet<_> = reviewed.iter().copied().collect();
    let mut discovered = BTreeSet::new();
    let mut ok = expected.len() == reviewed.len() && !expected.is_empty();
    for line in listing.lines() {
        if let Some(name) = line.strip_suffix(": test") {
            ok &= discovered.insert(name);
        }
        if line.ends_with(": benchmark") {
            ok = false;
        }
    }
    ok &= discovered == expected;
    let summary = format!(
        "test result: ok. {} passed; 0 failed; 0 ignored;",
        expected.len()
    );
    let mut summaries = body.lines().filter(|line| line.starts_with("test result:"));
    ok &= summaries.next().is_some_and(|s| s.starts_with(&summary)) && summaries.next().is_none();
    let mut cases = Map::new();
    let text = format!("\n{body}");
    for block in text.split("\ntest ").skip(1) {
        let Some((name, output)) = block.split_once(" ... ") else {
            if !block.starts_with("result:") {
                ok = false;
            }
            continue;
        };
        let Some(&known) = expected.get(name) else {
            ok = false;
            continue;
        };
        let (key, case) = if let Some(seed) = seed {
            (known, hegel::property(output, seed))
        } else {
            trace::case(known, output)
        };
        ok &= case.get("ok").and_then(Value::as_bool) == Some(true) && !cases.contains_key(key);
        cases.insert(key.to_owned(), case);
    }
    (ok && cases.len() == expected.len(), Value::Object(cases))
}
