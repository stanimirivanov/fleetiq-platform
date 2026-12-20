//! Reconcile independent review, pinned libtest discovery, and serial test outcomes.
//! Never copy test names or arbitrary output from a child into published evidence.
mod hegel;
mod trace;

use super::Suite;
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
    "removing_any_identifiers_changes_the_asset",
    "changing_one_scope_field_changes_the_asset",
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

pub(super) fn evaluate(suite: Suite, listing: &str, body: &str) -> (Vec<&'static str>, Value) {
    let reviewed = match suite {
        Suite::StrictText(_) => STRICT,
        Suite::Aggregate(_) => AGGREGATE,
        Suite::FirstReceipt => TRACES,
    };
    let mut reasons = Vec::new();
    let expected: BTreeSet<_> = reviewed.iter().copied().collect();
    let mut discovered = BTreeSet::new();
    let mut discovery_ok = expected.len() == reviewed.len() && !expected.is_empty();
    for line in listing.lines() {
        if let Some(name) = line.strip_suffix(": test") {
            discovery_ok &= discovered.insert(name);
        }
        if line.ends_with(": benchmark") {
            discovery_ok = false;
        }
    }
    if !discovery_ok || discovered != expected {
        reasons.push("discovery_mismatch");
    }
    let mut inventory_ok = true;
    let mut cases_ok = true;
    let summary = format!(
        "test result: ok. {} passed; 0 failed; 0 ignored;",
        expected.len()
    );
    let mut summaries = body.lines().filter(|line| line.starts_with("test result:"));
    let summary_ok =
        summaries.next().is_some_and(|s| s.starts_with(&summary)) && summaries.next().is_none();
    let mut cases = Map::new();
    let text = format!("\n{body}");
    for block in text.split("\ntest ").skip(1) {
        let Some((name, output)) = block.split_once(" ... ") else {
            if !block.starts_with("result:") {
                inventory_ok = false;
            }
            continue;
        };
        let Some(&known) = expected.get(name) else {
            inventory_ok = false;
            continue;
        };
        let (key, case) = match suite {
            Suite::StrictText(seed) | Suite::Aggregate(seed) => {
                (known, hegel::property(output, seed))
            }
            Suite::FirstReceipt => trace::case(known, output),
        };
        cases_ok &= case.get("ok").and_then(Value::as_bool) == Some(true);
        inventory_ok &= cases.insert(key.to_owned(), case).is_none();
    }
    if !inventory_ok || cases.len() != expected.len() {
        reasons.push("execution_mismatch");
    }
    if !summary_ok {
        reasons.push("summary_mismatch");
    }
    if !cases_ok {
        reasons.push("case_failed");
    }
    (reasons, Value::Object(cases))
}
