//! Exercise the MQTT handoff through the operator command and real files.
#![cfg(test)]

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fmt::Write,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};

const EXAMPLES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../contracts/hardware/mqtt/v1"
);
const PLAN: &str = "cc801f134ca342011f1a8cc149d3c0694b3e48aa099a734ab7e7390fcedb2d84";

fn example(name: &str) -> Vec<u8> {
    fs::read(Path::new(EXAMPLES).join(name)).expect("synthetic example")
}

fn json_file(name: &str) -> Value {
    serde_json::from_slice(&example(name)).expect("example JSON")
}

fn run(root: &Path, pin: &str, authorization: Option<&str>, report: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_fleetiq-xtask"))
        .arg("mqtt-report")
        .arg(root)
        .arg(pin)
        .args(authorization)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run xtask");
    // A bad plan is rejected before the checker consumes stdin.
    if let Err(error) = child.stdin.take().expect("stdin").write_all(report) {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }
    let output = child.wait_with_output().expect("xtask output");
    for stream in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(stream);
        assert!(!text.contains(root.to_string_lossy().as_ref()));
        assert!(!text.contains(pin));
        assert!(authorization.is_none_or(|value| !text.contains(value)));
    }
    output
}

fn reject(output: &Output, reason: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert_eq!(output.stdout, b"");
    assert!(stderr.contains(reason), "{stderr}");
    assert!(!stderr.contains("private-marker"));
}

#[test]
fn checks_all_published_outcomes_and_rejects_relabeling() {
    for outcome in ["passed", "failed", "incomplete", "not-run"] {
        let bytes = example(&format!("{outcome}.json"));
        let output = run(Path::new(EXAMPLES), PLAN, None, &bytes);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            output.stdout,
            format!("valid synthetic report: {outcome}; no support claim\n").as_bytes()
        );
        let mut report: Value = serde_json::from_slice(&bytes).expect("report");
        report["verdict"] = json!(if outcome == "passed" {
            "not-run"
        } else {
            "passed"
        });
        reject(
            &run(
                Path::new(EXAMPLES),
                PLAN,
                None,
                report.to_string().as_bytes(),
            ),
            "verdict",
        );
    }
}

struct Bundle(PathBuf);

impl Bundle {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "fleetiq-mqtt-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).expect("fresh directory");
        fs::write(path.join("evidence.bin"), example("evidence.bin")).expect("evidence");
        Self(path)
    }

    fn pin(&self, name: &str, data: &Value) -> String {
        let bytes = data.to_string();
        fs::write(self.0.join(name), &bytes).expect("reviewed metadata");
        let mut pin = String::new();
        for byte in Sha256::digest(bytes) {
            write!(pin, "{byte:02x}").expect("digest");
        }
        pin
    }

    fn check(&self, plan: &Value, report: &Value, authorization: Option<&Value>) -> Output {
        let pin = self.pin("plan.json", plan);
        let mut bound = report.clone();
        bound["plan_sha256"] = json!(pin);
        let authority = authorization.map(|auth| {
            let mut auth = auth.clone();
            auth["plan_sha256"] = json!(pin);
            self.pin("authorization.json", &auth)
        });
        run(
            &self.0,
            &pin,
            authority.as_deref(),
            bound.to_string().as_bytes(),
        )
    }
}

impl Drop for Bundle {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("remove disposable synthetic examples");
    }
}

#[test]
fn original_requires_current_external_authorization_and_retrievable_bytes() {
    let bundle = Bundle::new();
    let mut plan = json_file("plan.json");
    plan["source"] = json!({"original":{"custody":"store-1"}});
    plan["scope"] = json!("isolated-device");
    let mut report = json_file("passed.json");
    report["scope"] = json!("isolated-device");
    let mut auth = json!({
        "scope":"isolated-device", "custody":"store-1", "authorization_id":"review-1",
        "issued_at":150, "expires_at":4_102_444_800_u64, "max_bytes":1024
    });
    let accepted = bundle.check(&plan, &report, Some(&auth));
    assert_eq!(
        accepted.stdout,
        b"valid original report: passed; no support claim\n",
        "{}",
        String::from_utf8_lossy(&accepted.stderr)
    );
    reject(&bundle.check(&plan, &report, None), "authorization");
    for (field, bad) in [
        ("expires_at", json!(600)),
        ("issued_at", json!(210)),
        ("scope", json!("sanitized-replay")),
        ("custody", json!("other")),
        ("max_bytes", json!(0)),
    ] {
        let mut changed = auth.clone();
        changed[field] = bad;
        reject(
            &bundle.check(&plan, &report, Some(&changed)),
            "authorization",
        );
    }
    fs::remove_file(bundle.0.join("evidence.bin")).expect("simulate loss");
    reject(&bundle.check(&plan, &report, Some(&auth)), "evidence.bin");
    fs::write(bundle.0.join("evidence.bin"), b"changed").expect("tamper");
    reject(&bundle.check(&plan, &report, Some(&auth)), "digest");
    auth["max_bytes"] = json!(2);
    reject(&bundle.check(&plan, &report, Some(&auth)), "oversized");
}

#[test]
fn rejects_changed_grant_bytes_and_a_pinned_grant_for_another_plan() {
    let bundle = Bundle::new();
    let mut plan = json_file("plan.json");
    plan["source"] = json!({"original":{"custody":"store-1"}});
    plan["scope"] = json!("isolated-device");
    let plan_pin = bundle.pin("plan.json", &plan);
    let mut report = json_file("passed.json");
    report["scope"] = plan["scope"].clone();
    report["plan_sha256"] = json!(plan_pin);
    let bytes = report.to_string();
    let check = |pin: &str| run(&bundle.0, &plan_pin, Some(pin), bytes.as_bytes());
    let mut grant = json!({
        "scope":"isolated-device", "custody":"store-1", "authorization_id":"review-1",
        "issued_at":150, "expires_at":4_102_444_800_u64, "max_bytes":1024,
        "plan_sha256":plan_pin
    });
    let grant_pin = bundle.pin("authorization.json", &grant);
    let accepted = check(&grant_pin);
    assert!(accepted.status.success());
    assert_eq!(accepted.stderr, b"");

    grant["max_bytes"] = json!(2048);
    bundle.pin("authorization.json", &grant);
    reject(&check(&grant_pin), "authorization pin mismatch");

    grant["max_bytes"] = json!(1024);
    grant["plan_sha256"] = json!(PLAN);
    let unrelated_pin = bundle.pin("authorization.json", &grant);
    reject(&check(&unrelated_pin), "outside approved scope");
}

#[test]
fn rejects_future_original_even_in_an_open_capture_window() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let bundle = Bundle::new();
    let mut plan = json_file("plan.json");
    plan["source"] = json!({"original":{"custody":"store-1"}});
    plan["scope"] = json!("isolated-device");
    plan["window_start"] = json!(now - 100);
    plan["window_end"] = json!(now + 4000);
    let mut report = json_file("passed.json");
    report["scope"] = json!("isolated-device");
    report["evidence"]["captured"]["started_at"] = json!(now + 1000);
    report["evidence"]["captured"]["ended_at"] = json!(now + 2000);
    let auth = json!({
        "scope":"isolated-device", "custody":"store-1", "authorization_id":"review-1",
        "issued_at":150, "expires_at":now + 5000, "max_bytes":1024
    });
    reject(&bundle.check(&plan, &report, Some(&auth)), "authorization");
}

#[cfg(unix)]
#[test]
fn rejects_symlinked_bundle_or_evidence() {
    use std::os::unix::fs::symlink;
    let bundle = Bundle::new();
    let alias = bundle.0.join("alias");
    symlink(EXAMPLES, &alias).expect("symlink bundle");
    for directory in [&alias, &alias.join(""), &alias.join(".")] {
        reject(
            &run(directory, PLAN, None, &example("passed.json")),
            "directory",
        );
    }
    let path = bundle.0.join("evidence.bin");
    fs::remove_file(&path).expect("replace test fixture");
    symlink(Path::new(EXAMPLES).join("evidence.bin"), &path).expect("symlink artifact");
    reject(
        &bundle.check(&json_file("plan.json"), &json_file("passed.json"), None),
        "symlink",
    );
}

fn check_report(report: &Value) -> Output {
    run(
        Path::new(EXAMPLES),
        PLAN,
        None,
        report.to_string().as_bytes(),
    )
}

#[test]
fn rejects_missing_or_mutable_identities_and_plan_substitution() {
    let bundle = Bundle::new();
    let report = json_file("passed.json");
    for field in [
        "role",
        "model",
        "hardware",
        "firmware",
        "codec",
        "settings_sha256",
        "mqtt",
        "qos",
        "tls",
    ] {
        let mut plan = json_file("plan.json");
        plan["target"]
            .as_object_mut()
            .expect("target")
            .remove(field);
        reject(&bundle.check(&plan, &report, None), "plan.json");
    }
    for (field, bad) in [
        ("run_id", json!("")),
        ("contract", json!("tcp-v1")),
        ("frozen_at", json!(220)),
        ("scenario_revision", json!("latest")),
    ] {
        let mut plan = json_file("plan.json");
        plan[field] = bad;
        reject(&bundle.check(&plan, &report, None), "MQTT");
    }
    let mut plan = json_file("plan.json");
    plan["target"]["settings_sha256"] = json!("latest");
    reject(&bundle.check(&plan, &report, None), "identity");
    plan = json_file("plan.json");
    plan["target"]["role"] = json!("gateway");
    let changed = bundle.pin("plan.json", &plan);
    reject(&run(&bundle.0, PLAN, None, &example("passed.json")), "pin");
    reject(
        &run(&bundle.0, &changed, None, &example("passed.json")),
        "scope",
    );
}

#[test]
fn distinguishes_negative_unknown_and_unsupported_observations() {
    for case in ["disconnect", "broker_restart", "device_reboot"] {
        for (field, value) in [
            ("puback", "no"),
            ("probe_receipt", "yes"),
            ("fleet_receipt", "yes"),
            ("deletion", "broker-puback"),
            ("buffered", "no"),
            ("retried", "unsupported"),
            ("same_key", "no"),
            ("same_bytes", "unknown"),
        ] {
            let mut report = json_file("passed.json");
            report[case]["passed"][field] = json!(value);
            reject(&check_report(&report), case);
            let verdict = if value == "unknown" {
                "incomplete"
            } else {
                "failed"
            };
            report["verdict"] = json!(verdict);
            report[case] = json!({(verdict): report[case]["passed"]});
            assert!(check_report(&report).status.success());
        }
    }
    let mut report = json_file("incomplete.json");
    report["cleanup"] = json!("failed");
    reject(&check_report(&report), "verdict");
    report["verdict"] = json!("failed");
    assert!(check_report(&report).status.success());
}

#[test]
fn rejects_impossible_deletion_triggers_even_on_failed_cases() {
    for case in [
        "disconnect",
        "broker_restart",
        "device_reboot",
        "receipt_probe",
    ] {
        for (trigger, field) in [
            ("broker-puback", "puback"),
            ("probe-receipt", "probe_receipt"),
            ("fleet-receipt", "fleet_receipt"),
        ] {
            let mut report = json_file("passed.json");
            let mut data = report[case]["passed"].take();
            data["deletion"] = json!(trigger);
            report["verdict"] = json!("failed");
            for denied in ["no", "unsupported"] {
                data[field] = json!(denied);
                report[case] = json!({"failed":data});
                reject(&check_report(&report), "deletion trigger");
            }
            data[field] = json!("unknown");
            let verdict = if case == "receipt_probe" && trigger == "probe-receipt" {
                "incomplete"
            } else {
                "failed"
            };
            report[case] = json!({(verdict):data});
            report["verdict"] = json!(verdict);
            assert!(check_report(&report).status.success());
        }
    }
}

#[test]
fn installed_scenario_requires_independent_observations() {
    let bundle = Bundle::new();
    let mut plan = json_file("plan.json");
    let mut report = json_file("passed.json");
    plan["scenario_revision"] = json!("installed-1");
    reject(&bundle.check(&plan, &report, None), "verdict");
    report["installed"] = json!({"passed":{
        "puback":"yes","fleet_receipt":"yes","durable_storage":"yes",
        "downstream_visibility":"yes","deletion":"fleet-receipt"
    }});
    reject(&check_report(&report), "characterization");
    assert!(bundle.check(&plan, &report, None).status.success());
    for (trigger, field) in [
        ("broker-puback", "puback"),
        ("fleet-receipt", "fleet_receipt"),
    ] {
        for denied in ["no", "unsupported"] {
            let mut changed = report.clone();
            let mut data = changed["installed"]["passed"].take();
            data["deletion"] = json!(trigger);
            data[field] = json!(denied);
            changed["installed"] = json!({"failed":data});
            changed["verdict"] = json!("failed");
            reject(&bundle.check(&plan, &changed, None), "deletion trigger");
        }
    }
    for field in [
        "puback",
        "fleet_receipt",
        "durable_storage",
        "downstream_visibility",
    ] {
        let mut changed = report.clone();
        changed["installed"]["passed"][field] = json!("unknown");
        reject(&bundle.check(&plan, &changed, None), "installed");
    }
}

#[test]
fn locates_invalid_json_without_echoing_private_fields_or_values() {
    for (input, reason) in [
        (r#"{"private-marker": 1}"#, "contract mismatch"),
        (r#"{"contract":"private-marker"}"#, "contract mismatch"),
        (r#"{"private-marker": }"#, "syntax"),
        (r#"{"private-marker":"#, "truncated"),
    ] {
        let output = run(Path::new(EXAMPLES), PLAN, None, input.as_bytes());
        reject(&output, reason);
        let message = String::from_utf8_lossy(&output.stderr);
        assert!(message.contains("line 1, column "));
        assert!(message.contains("contracts/hardware/mqtt/v1/README.md"));
        assert!(message.len() < 256);
    }
}

#[test]
fn rejects_unbounded_ambiguous_and_self_approving_reports_without_echoing_input() {
    let mut report = json_file("passed.json");
    report["support"] = json!("private-marker");
    reject(&check_report(&report), "report JSON");
    let mut report = json_file("passed.json");
    let array: Vec<_> = report.as_object().expect("report").values().collect();
    reject(&check_report(&json!(array)), "report JSON");
    let mut positional = report.clone();
    positional["receipt_probe"]["passed"] = json!(["yes", "yes", "no", "probe-receipt"]);
    reject(&check_report(&positional), "named objects");
    report["verdict"] = json!({"passed":null});
    reject(&check_report(&report), "report JSON");
    let duplicate = String::from_utf8(example("passed.json"))
        .expect("utf8")
        .replacen('{', r#"{"installed":"not-run","#, 1);
    reject(
        &run(Path::new(EXAMPLES), PLAN, None, duplicate.as_bytes()),
        "report JSON",
    );
    let mut oversized = example("passed.json");
    oversized.resize(32 * 1024 + 1, b' ');
    reject(
        &run(Path::new(EXAMPLES), PLAN, None, &oversized),
        "oversized",
    );
}

#[test]
fn derivative_replay_needs_distinct_parent_and_reviewed_transformation() {
    let bundle = Bundle::new();
    let mut plan = json_file("plan.json");
    let mut report = json_file("passed.json");
    report["scope"] = json!("sanitized-replay");
    plan["scope"] = report["scope"].clone();
    let parent = bundle.pin("parent.bin", &json!("synthetic parent"));
    let description = bundle.pin("transformation.txt", &json!("replace identifiers"));
    plan["source"] = json!({"derivative":{
        "fixture_sha256":plan["source"]["synthetic"]["fixture_sha256"], "custody":"store-1",
        "parent_sha256":parent, "transformation_sha256":description
    }});
    let auth = json!({
        "scope":"sanitized-replay", "custody":"store-1", "authorization_id":"review-1",
        "issued_at":150, "expires_at":4_102_444_800_u64, "max_bytes":1024
    });
    let accepted = bundle.check(&plan, &report, Some(&auth));
    assert_eq!(
        accepted.stdout,
        b"valid derivative report: passed; no support claim\n"
    );
    fs::write(bundle.0.join("transformation.txt"), b"changed").expect("tamper");
    reject(&bundle.check(&plan, &report, Some(&auth)), "transformation");
    fs::remove_file(bundle.0.join("parent.bin")).expect("simulate loss");
    reject(&bundle.check(&plan, &report, Some(&auth)), "parent.bin");
}

#[test]
fn checks_direct_canrover_examples() {
    let root = Path::new(CANROVER);
    let pin = CANROVER_PIN;
    for outcome in ["passed", "failed", "incomplete", "not-run"] {
        let bytes = fs::read(root.join(format!("{outcome}.json"))).expect("v2 example");
        let output = run(root, pin, None, &bytes);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            output.stdout,
            format!("valid synthetic report: {outcome}; no support claim\n").as_bytes(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

const CANROVER: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../contracts/hardware/mqtt/v2"
);
const CANROVER_PIN: &str = "01498c85d712d5bc5014bdea8866eeb02d2a40477b64d2999c5b74a61efe7299";

fn canrover_json(name: &str) -> Value {
    serde_json::from_slice(&fs::read(Path::new(CANROVER).join(name)).expect("CANRover example"))
        .expect("CANRover JSON")
}

fn canrover_bundle() -> Bundle {
    let bundle = Bundle::new();
    fs::copy(
        Path::new(CANROVER).join("evidence.bin"),
        bundle.0.join("evidence.bin"),
    )
    .expect("CANRover fixture");
    bundle
}

fn canrover_check(report: &Value) -> Output {
    run(
        Path::new(CANROVER),
        CANROVER_PIN,
        None,
        report.to_string().as_bytes(),
    )
}

#[test]
fn canrover_pins_role_and_version_and_requires_authorized_custody() {
    let bundle = canrover_bundle();
    let mut plan = canrover_json("plan.json");
    let mut report = canrover_json("passed.json");
    for role in ["tracker", "gateway", "canrover-gateway"] {
        let mut changed = plan.clone();
        changed["target"]["role"] = json!(role);
        reject(&bundle.check(&changed, &report, None), "plan.json");
    }
    for field in [
        "model",
        "hardware",
        "firmware",
        "settings_sha256",
        "package_sha256",
        "route_sha256",
        "broker_sha256",
    ] {
        let mut changed = plan.clone();
        changed["target"]
            .as_object_mut()
            .expect("target")
            .remove(field);
        reject(&bundle.check(&changed, &report, None), "plan.json");
    }
    for field in [
        "settings_sha256",
        "package_sha256",
        "route_sha256",
        "broker_sha256",
    ] {
        let mut changed = plan.clone();
        changed["target"][field] = json!("private-marker");
        reject(&bundle.check(&changed, &report, None), "identity");
    }
    let changed = bundle.pin("plan.json", &plan);
    reject(
        &run(&bundle.0, CANROVER_PIN, None, report.to_string().as_bytes()),
        "pin",
    );
    reject(
        &run(&bundle.0, &changed, None, report.to_string().as_bytes()),
        "scope",
    );
    reject(
        &run(
            Path::new(CANROVER),
            CANROVER_PIN,
            None,
            &example("passed.json"),
        ),
        "contract mismatch",
    );
    reject(
        &run(
            Path::new(EXAMPLES),
            PLAN,
            None,
            report.to_string().as_bytes(),
        ),
        "contract mismatch",
    );
    let mut promotion = report.clone();
    promotion["scope"] = json!("isolated-device");
    reject(&canrover_check(&promotion), "scope");
    promotion["scope"] = json!("synthetic-fixture");
    promotion["support"] = json!("physical-pass");
    reject(&canrover_check(&promotion), "report JSON");
    plan["scope"] = json!("isolated-device");
    plan["source"] = json!({"original":{"custody":"store-1"}});
    report["scope"] = json!("isolated-device");
    reject(&bundle.check(&plan, &report, None), "authorization");
    let auth = json!({
        "scope":"isolated-device", "custody":"store-1", "authorization_id":"review-1",
        "issued_at":150, "expires_at":4_102_444_800_u64, "max_bytes":1024
    });
    reject(&bundle.check(&plan, &report, Some(&auth)), "synthetic");
    fs::write(bundle.0.join("evidence.bin"), example("evidence.bin")).expect("v1 fixture");
    report["evidence"]["captured"]["sha256"] =
        json!("d26de6a89c58864d58f2f328cc61f2c64918a89b6b4b793c2b24b3cbdafc8f6f");
    reject(&bundle.check(&plan, &report, Some(&auth)), "synthetic");
    let mock = b"distinct synthetic mock for custody validation";
    fs::write(bundle.0.join("evidence.bin"), mock).expect("mock custody");
    report["evidence"]["captured"]["sha256"] = json!(Sha256::digest(mock).iter().fold(
        String::new(),
        |mut pin, byte| {
            write!(pin, "{byte:02x}").expect("digest");
            pin
        }
    ));
    let output = bundle.check(&plan, &report, Some(&auth));
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        b"valid original report: passed; no support claim\n"
    );
    fs::remove_file(bundle.0.join("evidence.bin")).expect("simulate custody loss");
    reject(&bundle.check(&plan, &report, Some(&auth)), "evidence.bin");
}

#[test]
fn canrover_release_requires_independent_trigger_and_preserves_failures() {
    for (case, field, trigger) in [
        ("disconnect", "puback", "broker-puback"),
        ("probe_acceptance", "probe_accepted", "probe-accepted"),
        ("probe_quarantine", "probe_quarantined", "probe-quarantined"),
        ("skip", "actual_skip", "local-skip"),
        ("overflow", "actual_overwrite", "overflow"),
    ] {
        for denied in ["no", "unknown", "unsupported"] {
            let mut report = canrover_json("passed.json");
            let mut data = report[case]["passed"].take();
            data[field] = json!(denied);
            data["release"] = json!(trigger);
            let verdict = if denied == "unknown" && case != "disconnect" {
                "incomplete"
            } else {
                "failed"
            };
            report[case] = json!({(verdict): data});
            report["verdict"] = json!(verdict);
            reject(&canrover_check(&report), "deletion trigger");
        }
    }
    for case in ["normal_recovery", "stored_recovery"] {
        let mut report = canrover_json("passed.json");
        let mut data = report[case]["passed"].take();
        let field = if case == "normal_recovery" {
            "probe_accepted"
        } else {
            "probe_quarantined"
        };
        data["transfer"][field] = json!("unsupported");
        report[case] = json!({"failed":data});
        report["verdict"] = json!("failed");
        reject(&canrover_check(&report), "deletion trigger");
    }
    let mut report = canrover_json("failed.json");
    let output = canrover_check(&report);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        b"valid synthetic report: failed; no support claim\n"
    );
    report["verdict"] = json!("passed");
    reject(&canrover_check(&report), "verdict");
    let mut report = canrover_json("passed.json");
    let mut data = report["probe_acceptance"]["passed"].take();
    data["durable_acceptance"] = json!("yes");
    data["durable_quarantine"] = json!("yes");
    report["probe_acceptance"] = json!({"failed":data});
    report["verdict"] = json!("failed");
    reject(
        &canrover_check(&report),
        "contradictory durable dispositions",
    );
}

#[test]
fn canrover_installed_requires_both_durable_outcomes_and_independent_visibility() {
    let bundle = canrover_bundle();
    let mut plan = canrover_json("plan.json");
    let mut report = canrover_json("passed.json");
    plan["scenario_revision"] = json!("installed-2");
    reject(&bundle.check(&plan, &report, None), "verdict");
    report["installed_acceptance"] = json!({"passed":{
        "puback":"yes", "probe_accepted":"no", "probe_quarantined":"no", "fleet_accepted":"yes", "fleet_quarantined":"no",
        "durable_acceptance":"yes", "durable_quarantine":"no", "downstream_visibility":"yes", "release":"fleet-accepted"
    }});
    reject(&bundle.check(&plan, &report, None), "verdict");
    report["installed_quarantine"] = json!({"passed":{
        "puback":"yes", "probe_accepted":"no", "probe_quarantined":"no", "fleet_accepted":"no", "fleet_quarantined":"yes",
        "durable_acceptance":"no", "durable_quarantine":"yes", "downstream_visibility":"no", "release":"fleet-quarantined"
    }});
    let output = bundle.check(&plan, &report, None);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        b"valid synthetic report: passed; no support claim\n"
    );
    reject(&canrover_check(&report), "characterization");
    for (case, field, value) in [
        ("installed_acceptance", "durable_acceptance", "no"),
        ("installed_acceptance", "downstream_visibility", "unknown"),
        ("installed_quarantine", "durable_quarantine", "no"),
        ("installed_quarantine", "downstream_visibility", "yes"),
    ] {
        let mut changed = report.clone();
        changed[case]["passed"][field] = json!(value);
        reject(&bundle.check(&plan, &changed, None), case);
        let verdict = if value == "unknown" {
            "incomplete"
        } else {
            "failed"
        };
        changed[case] = json!({(verdict): changed[case]["passed"]});
        changed["verdict"] = json!(verdict);
        let output = bundle.check(&plan, &changed, None);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            output.stdout,
            format!("valid synthetic report: {verdict}; no support claim\n").as_bytes()
        );
    }
}

#[test]
fn canrover_rejects_contradictory_drop_causes_and_records_wrong_cause() {
    for case in ["skip", "overflow"] {
        for (skip, overwrite, release) in [
            ("yes", "yes", "local-skip"),
            ("yes", "no", "retained"),
            ("no", "yes", "unknown"),
        ] {
            let mut report = canrover_json("passed.json");
            let mut data = report[case]["passed"].take();
            data["actual_skip"] = json!(skip);
            data["actual_overwrite"] = json!(overwrite);
            data["release"] = json!(release);
            report[case] = json!({"failed":data});
            report["verdict"] = json!("failed");
            reject(&canrover_check(&report), "deletion trigger");
        }
        let mut report = canrover_json("passed.json");
        let other = if case == "skip" { "overflow" } else { "skip" };
        report[case] = json!({"failed":report[other]["passed"]});
        report["verdict"] = json!("failed");
        let output = canrover_check(&report);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            output.stdout,
            b"valid synthetic report: failed; no support claim\n"
        );
    }
}

#[test]
fn canrover_qos0_requires_all_non_effects() {
    for field in [
        "qos0_no_receipt",
        "qos0_not_pending",
        "qos0_not_receipt_eligible",
        "qos0_no_receipt_timer",
        "qos0_no_recovery_progress",
        "qos0_cursor_unchanged",
    ] {
        for value in ["no", "unsupported", "unknown"] {
            let mut report = canrover_json("passed.json");
            report["changing_fields"]["passed"][field] = json!(value);
            reject(&canrover_check(&report), "changing_fields");
            let verdict = if value == "unknown" {
                "incomplete"
            } else {
                "failed"
            };
            report["changing_fields"] = json!({(verdict):report["changing_fields"]["passed"]});
            report["verdict"] = json!(verdict);
            let output = canrover_check(&report);
            assert!(output.status.success(), "{output:?}");
            assert_eq!(
                output.stdout,
                format!("valid synthetic report: {verdict}; no support claim\n").as_bytes()
            );
        }
    }
}
