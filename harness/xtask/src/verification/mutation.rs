//! Run bounded mutation pilots and publish only validated mutation metadata.

use std::{
    collections::BTreeSet,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};

use super::{catalogue::Tool, runner::Outcome};

#[derive(Clone, Copy)]
pub(super) enum Target {
    Relationship,
    Identifier,
    LiveCursor,
    FrameProcessing,
    SdkProcessOutput,
    WasmSessionTurn,
}

struct TargetMetadata {
    name: &'static str,
    package: &'static str,
    file: &'static str,
    controls: &'static [Control],
}

struct Control {
    receipt_field: &'static str,
    function_name: &'static str,
    mutation_suffix: &'static str,
    required_matches: Option<(usize, &'static str)>,
}

impl Control {
    fn caught(&self, outcomes: &[Value]) -> Result<bool, &'static str> {
        let matching = outcomes.iter().filter(|outcome| {
            let Some(mutant) = outcome.pointer("/scenario/Mutant") else {
                return false;
            };
            mutant["name"]
                .as_str()
                .is_some_and(|name| name.ends_with(self.mutation_suffix))
                && mutant
                    .pointer("/function/function_name")
                    .and_then(Value::as_str)
                    == Some(self.function_name)
        });
        let (seen, caught) = matching.fold((0, 0), |(seen, caught), outcome| {
            (
                seen + 1,
                caught + usize::from(outcome["summary"] == "CaughtMutant"),
            )
        });
        if let Some((required, error)) = self.required_matches
            && seen != required
        {
            return Err(error);
        }
        Ok(seen > 0 && caught == seen)
    }
}

impl Target {
    const fn name(self) -> &'static str {
        self.metadata().name
    }

    pub(super) const fn package(self) -> &'static str {
        self.metadata().package
    }

    pub(super) const fn file(self) -> &'static str {
        self.metadata().file
    }

    const fn controls(self) -> &'static [Control] {
        self.metadata().controls
    }

    pub(super) const fn build_timeout(self) -> &'static str {
        match self {
            Self::WasmSessionTurn => "300",
            _ => "120",
        }
    }

    pub(super) const fn jobs(self) -> &'static str {
        match self {
            Self::WasmSessionTurn => "1",
            _ => "2",
        }
    }

    const fn baseline_failure(self) -> &'static str {
        match self {
            Self::SdkProcessOutput => {
                "the unmodified SDK process_output integration test suite did not pass"
            }
            Self::WasmSessionTurn => {
                "the unmodified WASM component_turn integration test suite did not pass"
            }
            _ => "the unmodified crate test suite did not pass",
        }
    }

    const fn metadata(self) -> TargetMetadata {
        match self {
            Self::Relationship => TargetMetadata {
                name: "relationship",
                package: "fleetiq-domain",
                file: "crates/domain/src/relationship.rs",
                controls: &[Control {
                    receipt_field: "interval_control_caught",
                    function_name: "EffectiveInterval::contains",
                    mutation_suffix: "replace < with <= in EffectiveInterval::contains",
                    required_matches: None,
                }],
            },
            Self::Identifier => TargetMetadata {
                name: "identifier",
                package: "fleetiq-domain",
                file: "crates/domain/src/identifier.rs",
                controls: &[Control {
                    receipt_field: "identifier_limit_control_caught",
                    function_name: "validate",
                    mutation_suffix: "replace > with >= in validate",
                    required_matches: None,
                }],
            },
            Self::LiveCursor => TargetMetadata {
                name: "live-cursor",
                package: "fleetiq-live",
                file: "crates/live/src/revision.rs",
                controls: &[Control {
                    receipt_field: "base_revision_control_caught",
                    function_name: "RevisionCursor::try_apply_delta",
                    mutation_suffix: "replace != with == in RevisionCursor::try_apply_delta",
                    required_matches: Some((
                        1,
                        "mutation report lacks the live cursor base revision control",
                    )),
                }],
            },
            Self::FrameProcessing => TargetMetadata {
                name: "frame-processing",
                package: "fleetiq-protocol-host",
                file: "crates/protocol-host/src/processing_gate.rs",
                controls: &[Control {
                    receipt_field: "frame_limit_controls_caught",
                    function_name: "FrameProcessingGate::apply",
                    mutation_suffix: "replace > with >= in FrameProcessingGate::apply",
                    required_matches: Some((
                        3,
                        "mutation report requires all three frame limit controls",
                    )),
                }],
            },
            Self::SdkProcessOutput => TargetMetadata {
                name: "sdk-process-output",
                package: "fleetiq-protocol-sdk",
                file: "crates/protocol-sdk/src/process_output.rs",
                controls: &[Control {
                    receipt_field: "output_byte_limit_control_caught",
                    function_name: "check_bytes",
                    mutation_suffix: "replace > with == in check_bytes",
                    required_matches: Some((
                        1,
                        "mutation report lacks the SDK output byte limit control",
                    )),
                }],
            },
            Self::WasmSessionTurn => TargetMetadata {
                name: "wasm-session-turn",
                package: "fleetiq-protocol-wasm",
                file: "crates/protocol-wasm/src/component_abi/session_turn.rs",
                controls: &[
                    Control {
                        receipt_field: "skipped_frame_consumption_control_caught",
                        function_name: "WasmSandbox::run_component_session_turn",
                        mutation_suffix: "with Err(ProtocolSessionTurnError::Framing(ProtocolFramePollError::Invocation(crate::ProtocolComponentInvocationError::Invocation(crate::InvocationError::FuelExhausted))))",
                        required_matches: Some((
                            1,
                            "mutation report lacks the WASM early framing failure control",
                        )),
                    },
                    Control {
                        receipt_field: "missing_error_source_control_caught",
                        function_name: "<impl Error for ProtocolSessionTurnError>::source",
                        mutation_suffix: "with None",
                        required_matches: Some((
                            1,
                            "mutation report lacks the WASM error source control",
                        )),
                    },
                ],
            },
        }
    }
}

pub(super) fn run(command: &mut Command, target: Target) -> Result<Value, Outcome> {
    let scratch = Scratch::create().map_err(not_run)?;
    for (name, _) in env::vars_os() {
        if name.to_string_lossy().starts_with("CARGO_MUTANTS_") {
            command.env_remove(name);
        }
    }
    let status = command
        .env("CARGO_MUTANTS_OUTPUT", &scratch.0)
        .env("RUSTFLAGS", "-D warnings")
        .env("RUSTDOCFLAGS", "-D warnings")
        .status()
        .map_err(|_| {
            not_run("could not start the bounded mutation command; install GNU timeout")
        })?;

    let code = status.code();
    let failure = Outcome::Failed { exit_code: code };
    match code {
        Some(0 | 2 | 3) => {}
        Some(4) => {
            eprintln!("mutation pilot incomplete: {}", target.baseline_failure());
            return Err(failure);
        }
        Some(124 | 137) => {
            eprintln!("mutation pilot incomplete: the whole-run deadline was reached");
            return Err(failure);
        }
        _ => {
            eprintln!(
                "mutation pilot incomplete: the mutation process did not finish successfully"
            );
            return Err(failure);
        }
    }

    let output = scratch.0.join("mutants.out");
    let report = read_json(&output.join("outcomes.json")).and_then(|outcomes| {
        let selected = read_json(&output.join("mutants.json"))?;
        summarize(target, &selected, &outcomes, code)
    });
    report.map_err(|reason| {
        eprintln!("mutation pilot incomplete: {reason}");
        failure
    })
}

fn not_run(reason: &str) -> Outcome {
    Outcome::NotRun {
        reason: reason.into(),
    }
}

fn read_json(path: &Path) -> Result<Value, &'static str> {
    let bytes = fs::read(path).map_err(|_| "missing mutation evidence")?;
    serde_json::from_slice(&bytes).map_err(|_| "invalid mutation evidence")
}

fn name(target: Target, mutant: &Value) -> Option<&str> {
    mutant["name"].as_str().filter(|name| {
        mutant["file"] == target.file()
            && mutant["package"] == target.package()
            && name
                .strip_prefix(target.file())
                .is_some_and(|tail| tail.starts_with(':'))
            && !name.chars().any(char::is_control)
    })
}

fn summarize(
    target: Target,
    selected: &Value,
    report: &Value,
    code: Option<i32>,
) -> Result<Value, &'static str> {
    if report["cargo_mutants_version"] != Tool::Mutants.expected()
        || report["end_time"].as_str().is_none_or(str::is_empty)
    {
        return Err("mutation report lacks the pinned version or a final timestamp");
    }
    let selected = selected.as_array().ok_or("missing selected mutations")?;
    let mut remaining = selected
        .iter()
        .map(|mutant| name(target, mutant))
        .collect::<Option<BTreeSet<_>>>()
        .filter(|names| !names.is_empty() && names.len() == selected.len())
        .ok_or("selected mutations are empty, out of scope or duplicated")?;
    let selected_mutations: Vec<_> = remaining.iter().copied().collect();
    let [baseline, mutants @ ..] = report["outcomes"].as_array().map_or(&[][..], Vec::as_slice)
    else {
        return Err("missing baseline outcome");
    };
    if baseline["scenario"] != "Baseline"
        || baseline["summary"] != "Success"
        || baseline["phase_results"]
            .as_array()
            .and_then(|phases| phases.last())
            .is_none_or(|phase| phase["phase"] != "Test")
    {
        return Err(target.baseline_failure());
    }

    let (mut caught, mut missed, mut unviable, mut timed_out) = (0_u64, Vec::new(), 0_u64, 0_u64);
    for outcome in mutants {
        let invalid_outcome = "outcome does not match a unique selected mutation";
        let mutant = outcome.pointer("/scenario/Mutant").ok_or(invalid_outcome)?;
        let name = name(target, mutant)
            .filter(|name| remaining.remove(name))
            .ok_or(invalid_outcome)?;
        match outcome["summary"].as_str() {
            Some("CaughtMutant") => caught += 1,
            Some("MissedMutant") => missed.push(name),
            Some("Unviable") => unviable += 1,
            Some("Timeout") => timed_out += 1,
            _ => return Err("unknown mutation outcome"),
        }
    }
    let expected_code = if timed_out > 0 {
        3
    } else if missed.is_empty() {
        0
    } else {
        2
    };
    if !remaining.is_empty()
        || code != Some(expected_code)
        || report["total_mutants"].as_u64() != u64::try_from(selected.len()).ok()
        || report["caught"] != caught
        || report["missed"] != missed.len()
        || report["unviable"] != unviable
        || report["timeout"] != timed_out
    {
        return Err("mutation report does not account for every selected case");
    }
    missed.sort_unstable();
    let mut evidence = [
        ("target", json!(target.name())),
        ("baseline_passed", json!(true)),
        ("selected", json!(selected.len())),
        ("caught", json!(caught)),
        ("missed", json!(missed.len())),
        ("unviable", json!(unviable)),
        ("timed_out", json!(timed_out)),
        ("selected_mutations", json!(selected_mutations)),
        ("missed_mutations", json!(missed)),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value))
    .collect::<serde_json::Map<_, _>>();
    for control in target.controls() {
        evidence.insert(
            control.receipt_field.to_owned(),
            json!(control.caught(mutants)?),
        );
    }
    Ok(Value::Object(evidence))
}

struct Scratch(PathBuf);

impl Scratch {
    fn create() -> Result<Self, &'static str> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "could not timestamp the mutation scratch directory")?;
        let directory = env::temp_dir().join(format!(
            "fleetiq-mutation-{}-{}",
            std::process::id(),
            stamp.as_nanos()
        ));
        fs::create_dir(&directory).map_err(|_| "could not create a fresh mutation directory")?;
        Ok(Self(directory))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if fs::remove_dir_all(&self.0).is_err() {
            eprintln!("could not clean up the mutation scratch directory");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_finished_runs_with_a_passing_baseline_account_for_every_mutation() {
        let target = Target::Relationship;
        let file = target.file();
        let control = json!({
            "name": format!("{file}:130:68: replace < with <= in EffectiveInterval::contains"),
            "file": file,
            "package": "fleetiq-domain",
            "function": { "function_name": "EffectiveInterval::contains" },
        });
        let survivor = json!({
            "name": format!("{file}:21:9: replace UnixTimeMillis::get -> i64 with 0"),
            "file": file,
            "package": "fleetiq-domain",
        });
        let selected = json!([control, survivor]);
        let mut report = json!({
            "cargo_mutants_version": Tool::Mutants.expected(),
            "end_time": "2026-11-25T12:00:00Z",
            "total_mutants": 2,
            "caught": 1,
            "missed": 1,
            "timeout": 0,
            "unviable": 0,
            "outcomes": [
                { "scenario": "Baseline", "summary": "Success", "phase_results": [{ "phase": "Test" }] },
                { "scenario": { "Mutant": control }, "summary": "CaughtMutant" },
                { "scenario": { "Mutant": survivor }, "summary": "MissedMutant" },
            ],
        });
        let receipt = summarize(target, &selected, &report, Some(2)).unwrap();
        assert_eq!(receipt["target"], "relationship");
        assert_eq!(receipt["baseline_passed"], true);
        assert_eq!(
            receipt["selected_mutations"],
            json!([control["name"], survivor["name"]])
        );
        assert_eq!(receipt["interval_control_caught"], true);
        assert_eq!(receipt["missed_mutations"][0], survivor["name"]);
        assert!(summarize(target, &selected, &report, Some(0)).is_err());

        report["outcomes"][2]["summary"] = json!("Timeout");
        report["missed"] = json!(0);
        report["timeout"] = json!(1);
        assert_eq!(
            summarize(target, &selected, &report, Some(3)).unwrap()["timed_out"],
            1
        );

        let mut incomplete = report.clone();
        incomplete["outcomes"].as_array_mut().unwrap().pop();
        assert!(summarize(target, &selected, &incomplete, Some(3)).is_err());

        let mut interrupted = report.clone();
        interrupted["end_time"] = Value::Null;
        assert!(summarize(target, &selected, &interrupted, Some(3)).is_err());

        report["outcomes"][0]["summary"] = json!("Failure");
        assert!(summarize(target, &selected, &report, Some(3)).is_err());
    }

    #[test]
    fn identifier_evidence_records_the_exact_limit_control_for_its_own_target() {
        let control = json!({
            "name": "crates/domain/src/identifier.rs:291:15: replace > with >= in validate",
            "file": "crates/domain/src/identifier.rs",
            "package": "fleetiq-domain",
            "function": { "function_name": "validate" },
        });
        let selected = json!([control]);
        let mut report = json!({
            "cargo_mutants_version": Tool::Mutants.expected(),
            "end_time": "2026-11-25T12:00:00Z",
            "total_mutants": 1,
            "caught": 1,
            "missed": 0,
            "timeout": 0,
            "unviable": 0,
            "outcomes": [
                { "scenario": "Baseline", "summary": "Success", "phase_results": [{ "phase": "Test" }] },
                { "scenario": { "Mutant": control }, "summary": "CaughtMutant" },
            ],
        });

        let receipt = summarize(Target::Identifier, &selected, &report, Some(0)).unwrap();
        assert_eq!(receipt["target"], "identifier");
        assert_eq!(receipt["identifier_limit_control_caught"], true);
        assert_eq!(receipt["selected_mutations"], json!([control["name"]]));
        assert!(summarize(Target::Relationship, &selected, &report, Some(0)).is_err());

        report["outcomes"][1]["summary"] = json!("MissedMutant");
        report["caught"] = json!(0);
        report["missed"] = json!(1);
        let receipt = summarize(Target::Identifier, &selected, &report, Some(2)).unwrap();
        assert_eq!(receipt["identifier_limit_control_caught"], false);
        assert_eq!(receipt["missed_mutations"], json!([control["name"]]));
    }

    #[test]
    fn live_cursor_evidence_requires_the_exact_base_revision_control() {
        let control = json!({
            "name": "crates/live/src/revision.rs:123:34: replace != with == in RevisionCursor::try_apply_delta",
            "file": "crates/live/src/revision.rs",
            "package": "fleetiq-live",
            "function": { "function_name": "RevisionCursor::try_apply_delta" },
        });
        let survivor = json!({
            "name": "crates/live/src/revision.rs:26:9: replace ProjectionRevision::get -> u64 with 0",
            "file": "crates/live/src/revision.rs",
            "package": "fleetiq-live",
        });
        let selected = json!([control, survivor]);
        let report = json!({
            "cargo_mutants_version": Tool::Mutants.expected(),
            "end_time": "2026-11-25T12:00:00Z",
            "total_mutants": 2,
            "caught": 1,
            "missed": 1,
            "timeout": 0,
            "unviable": 0,
            "outcomes": [
                { "scenario": "Baseline", "summary": "Success", "phase_results": [{ "phase": "Test" }] },
                { "scenario": { "Mutant": control }, "summary": "CaughtMutant" },
                { "scenario": { "Mutant": survivor }, "summary": "MissedMutant" },
            ],
        });
        let target = Target::LiveCursor;
        let receipt = summarize(target, &selected, &report, Some(2)).unwrap();
        assert_eq!(receipt["target"], "live-cursor");
        assert_eq!(receipt["baseline_passed"], true);
        assert_eq!(receipt["base_revision_control_caught"], true);
        assert_eq!(receipt["caught"], 1);
        assert_eq!(receipt["missed"], 1);
        assert_eq!(receipt["unviable"], 0);
        assert_eq!(receipt["timed_out"], 0);
        assert_eq!(receipt["missed_mutations"], json!([survivor["name"]]));

        let mut wrong_package = selected.clone();
        wrong_package[0]["package"] = json!("fleetiq-domain");
        assert_eq!(
            summarize(target, &wrong_package, &report, Some(2)),
            Err("selected mutations are empty, out of scope or duplicated"),
        );

        let mut incomplete = report.clone();
        incomplete["outcomes"].as_array_mut().unwrap().pop();
        assert_eq!(
            summarize(target, &selected, &incomplete, Some(2)),
            Err("mutation report does not account for every selected case"),
        );

        let mut unrelated = report.clone();
        unrelated["outcomes"][1]["scenario"]["Mutant"]["function"]["function_name"] =
            json!("RevisionCursor::new");
        assert_eq!(
            summarize(target, &selected, &unrelated, Some(2)),
            Err("mutation report lacks the live cursor base revision control"),
        );

        let mut missed_control = report;
        missed_control["outcomes"][1]["summary"] = json!("MissedMutant");
        missed_control["caught"] = json!(0);
        missed_control["missed"] = json!(2);
        let receipt = summarize(target, &selected, &missed_control, Some(2)).unwrap();
        assert_eq!(receipt["base_revision_control_caught"], false);
        assert_eq!(receipt["missed"], 2);
    }

    #[test]
    fn frame_processing_evidence_distinguishes_caught_surviving_and_unviable_mutants() {
        let file = "crates/protocol-host/src/processing_gate.rs";
        let mutant = |location, description, function| {
            json!({
                "name": format!("{file}:{location}: {description}"),
                "file": file,
                "package": "fleetiq-protocol-host",
                "function": { "function_name": function },
            })
        };
        let [output_limit, reply_limit, byte_limit] =
            ["92:34", "99:26", "109:30"].map(|location| {
                mutant(
                    location,
                    "replace > with >= in FrameProcessingGate::apply",
                    "FrameProcessingGate::apply",
                )
            });
        let unviable = mutant(
            "90:9",
            "replace FrameProcessingGate::apply -> Result<AppliedFrameProcessingOutput, FrameProcessingValidationError> with Ok(Default::default())",
            "FrameProcessingGate::apply",
        );
        let mut selected = json!([output_limit, reply_limit, byte_limit, unviable]);
        let mut report = json!({
            "cargo_mutants_version": Tool::Mutants.expected(),
            "end_time": "2026-12-12T12:00:00Z",
            "total_mutants": 4,
            "caught": 3,
            "missed": 0,
            "timeout": 0,
            "unviable": 1,
            "outcomes": [
                { "scenario": "Baseline", "summary": "Success", "phase_results": [{ "phase": "Test" }] },
                { "scenario": { "Mutant": output_limit }, "summary": "CaughtMutant" },
                { "scenario": { "Mutant": reply_limit }, "summary": "CaughtMutant" },
                { "scenario": { "Mutant": byte_limit }, "summary": "CaughtMutant" },
                { "scenario": { "Mutant": unviable }, "summary": "Unviable" },
            ],
        });
        let target = Target::FrameProcessing;
        let receipt = summarize(target, &selected, &report, Some(0)).unwrap();
        assert_eq!(receipt["target"], "frame-processing");
        assert_eq!(receipt["baseline_passed"], true);
        assert_eq!(receipt["frame_limit_controls_caught"], true);

        report["outcomes"][3]["summary"] = json!("MissedMutant");
        report["caught"] = json!(2);
        report["missed"] = json!(1);
        let receipt = summarize(target, &selected, &report, Some(2)).unwrap();
        assert_eq!(receipt["frame_limit_controls_caught"], false);
        assert_eq!(receipt["caught"], 2);
        assert_eq!(receipt["missed"], 1);
        assert_eq!(receipt["unviable"], 1);
        assert_eq!(receipt["missed_mutations"], json!([byte_limit["name"]]));

        selected.as_array_mut().unwrap().remove(2);
        report["outcomes"].as_array_mut().unwrap().remove(3);
        report["total_mutants"] = json!(3);
        report["missed"] = json!(0);
        assert_eq!(
            summarize(target, &selected, &report, Some(0)),
            Err("mutation report requires all three frame limit controls"),
        );
    }

    #[test]
    fn sdk_process_output_evidence_requires_the_weakened_byte_limit_control() {
        let control = json!({
            "name": "crates/protocol-sdk/src/process_output.rs:74:20: replace > with == in check_bytes",
            "file": "crates/protocol-sdk/src/process_output.rs",
            "package": "fleetiq-protocol-sdk",
            "function": { "function_name": "check_bytes" },
        });
        let selected = json!([control]);
        let mut report = json!({
            "cargo_mutants_version": Tool::Mutants.expected(),
            "end_time": "2026-12-12T12:00:00Z",
            "total_mutants": 1,
            "caught": 0,
            "missed": 1,
            "timeout": 0,
            "unviable": 0,
            "outcomes": [
                { "scenario": "Baseline", "summary": "Success", "phase_results": [{ "phase": "Test" }] },
                { "scenario": { "Mutant": control }, "summary": "MissedMutant" },
            ],
        });
        let target = Target::SdkProcessOutput;
        let receipt = summarize(target, &selected, &report, Some(2)).unwrap();
        assert_eq!(receipt["target"], "sdk-process-output");
        assert_eq!(receipt["output_byte_limit_control_caught"], false);
        assert_eq!(receipt["missed_mutations"], json!([control["name"]]));

        report["outcomes"][1]["summary"] = json!("CaughtMutant");
        report["caught"] = json!(1);
        report["missed"] = json!(0);
        let receipt = summarize(target, &selected, &report, Some(0)).unwrap();
        assert_eq!(receipt["output_byte_limit_control_caught"], true);

        report["outcomes"][1]["scenario"]["Mutant"]["function"]["function_name"] =
            json!("check_decimal_scale");
        assert_eq!(
            summarize(target, &selected, &report, Some(0)),
            Err("mutation report lacks the SDK output byte limit control"),
        );

        report["outcomes"][0]["summary"] = json!("Failure");
        assert_eq!(
            summarize(target, &selected, &report, Some(0)),
            Err("the unmodified SDK process_output integration test suite did not pass"),
        );
    }
}
