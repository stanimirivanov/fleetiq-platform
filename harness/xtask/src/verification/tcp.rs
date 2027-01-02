//! Offline validation of a frozen `FleetIQ` TCP run. No support or activation authority.
use super::{
    download::verify,
    hardware::{valid_digest, valid_id},
    regular_file,
};
use serde::Deserialize;
use std::{fs::File, io::Read, path::Path};

const MANIFEST: &str = "ba9852ad2c5635bc75555ac798a284919574c4ebf18bd884c6504a7f7146a6ad";
const LIMIT: u64 = 32 * 1024;

const CONTRACT: &str = "fleetiq-tcp-evidence-v1";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    contract: String,
    run: String,
    scope: String,
    target: Target,
    frozen_at: u64,
    window_start: u64,
    window_end: u64,
    source: Source,
    cases: Vec<Expectation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    id: String,
    firmware: String,
    settings_sha256: String,
    server_build: String,
    manifest_sha256: String,
    transport: String,
    trust: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
enum Source {
    Synthetic {
        fixture_sha256: String,
    },
    Original {
        custody: String,
        authorization: String,
        operator: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Expectation {
    test: String,
    case: String,
    expected: String,
    expected_pending: Vec<String>,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Observation {
    test: String,
    case: String,
    expected: String,
    observed: String,
    pending: Vec<String>,
    result: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    contract: String,
    plan_sha256: String,
    run: String,
    scope: String,
    started_at: u64,
    finished_at: u64,
    cases: Vec<Observation>,
    evidence_sha256: String,
    cleanup: String,
    result: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    run: String,
    scope: String,
    started_at: u64,
    finished_at: u64,
    cases: Vec<Observation>,
    cleanup: String,
}

fn read(input: impl Read, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    input
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read evidence")?;
    if bytes.is_empty() || bytes.len() as u64 > limit {
        return Err("empty or oversized evidence".into());
    }
    Ok(bytes)
}

fn pinned(root: &Path, name: &str, pin: &str, limit: u64) -> Result<Vec<u8>, String> {
    let file = File::open(regular_file(root, name)?).map_err(|_| "cannot open evidence")?;
    let bytes = read(file, limit)?;
    verify(&bytes, pin).map_err(|_| format!("{name} pin mismatch"))?;
    Ok(bytes)
}

fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    // Serde also accepts positional structs. Only the three list fields allow arrays.
    fn named(key: &str, value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::Object(fields) => fields.iter().all(|(k, v)| named(k, v)),
            serde_json::Value::Array(items) => {
                matches!(key, "cases" | "pending" | "expected_pending")
                    && items.iter().all(|v| named("", v))
            }
            _ => true,
        }
    }
    let shape: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| "invalid JSON")?;
    if !named("", &shape) {
        return Err("expected named evidence fields".into());
    }
    // Deserialize the original bytes so duplicate keys are rejected.
    serde_json::from_slice(bytes).map_err(|_| "invalid TCP evidence schema".into())
}

pub(crate) fn run(root: &Path, pin: &str, review: Option<&str>) -> Result<(), String> {
    let root = root.components().collect::<std::path::PathBuf>();
    if !root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err("expected a real evidence directory".into());
    }
    let plan: Plan = parse(&pinned(&root, "plan.json", pin, LIMIT)?)?;
    let bytes = read(std::io::stdin().lock(), LIMIT)?;
    let report: Report = parse(&bytes)?;
    let target = &plan.target;
    if plan.contract != CONTRACT
        || report.contract != CONTRACT
        || report.plan_sha256 != pin
        || report.run != plan.run
        || report.scope != plan.scope
        || !valid_id(&plan.run)
        || !valid_id(&target.id)
        || !valid_id(&target.firmware)
        || !valid_id(&target.server_build)
        || !valid_digest(&target.settings_sha256)
        || target.manifest_sha256 != MANIFEST
        || target.transport != "tcp"
        || plan.frozen_at >= plan.window_start
        || plan.window_start >= plan.window_end
        || report.started_at < plan.window_start
        || report.started_at > report.finished_at
        || report.finished_at > plan.window_end
    {
        return Err("target, run or window mismatch".into());
    }
    match (
        &plan.source,
        review,
        plan.scope.as_str(),
        target.trust.as_str(),
    ) {
        (Source::Synthetic { fixture_sha256 }, None, "synthetic", "isolated-loopback") => {
            let fixture: Fixture = parse(&pinned(&root, "fixture.json", fixture_sha256, LIMIT)?)?;
            if report.evidence_sha256 != *fixture_sha256
                || report.scope != fixture.scope
                || report.run != fixture.run
                || report.started_at != fixture.started_at
                || report.finished_at != fixture.finished_at
                || report.cases != fixture.cases
                || report.cleanup != fixture.cleanup
            {
                return Err("fixture mismatch".into());
            }
        }
        (Source::Original { .. }, Some(review_pin), "plaintext-board", "isolated-plaintext")
        | (
            Source::Original { .. },
            Some(review_pin),
            "authenticated-board" | "installed" | "field",
            "device-mtls",
        ) => {
            let approval: Review = parse(&pinned(&root, "review.json", review_pin, LIMIT)?)?;
            approval.validate(&plan, &report, &bytes)?;
            pinned(
                &root,
                "original.bin",
                &report.evidence_sha256,
                8 * 1024 * 1024,
            )?;
        }
        _ => return Err("scope requires matching trust, provenance and independent review".into()),
    }
    report.validate_cases(&plan)?;
    println!("{} {}", plan.scope, report.result);
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    plan_sha256: String,
    report_sha256: String,
    custody: String,
    authorization: String,
    reviewer: String,
    authorized_at: u64,
    retrieved_at: u64,
    expires_at: u64,
    active: bool,
}

impl Review {
    fn validate(&self, plan: &Plan, report: &Report, bytes: &[u8]) -> Result<(), String> {
        use std::time::{SystemTime, UNIX_EPOCH};
        let Source::Original {
            custody,
            authorization,
            operator,
        } = &plan.source
        else {
            return Err("original required".into());
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "review clock unavailable")?
            .as_secs();
        if self.plan_sha256 != report.plan_sha256
            || verify(bytes, &self.report_sha256).is_err()
            || !valid_id(authorization)
            || !valid_id(custody)
            || !valid_id(operator)
            || !valid_id(&self.reviewer)
            || self.authorization != *authorization
            || self.custody != *custody
            || self.reviewer == *operator
            || !self.active
            || self.authorized_at < plan.frozen_at
            || self.authorized_at > report.started_at
            || self.retrieved_at < report.finished_at
            || self.retrieved_at > now
            || now >= self.expires_at
        {
            return Err("missing or inconsistent independent retrieval or authorization".into());
        }
        Ok(())
    }
}

fn valid_set(items: &[String]) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    items.len() <= 64 && items.iter().all(|v| valid_id(v) && seen.insert(v))
}

impl Report {
    fn validate_cases(&self, plan: &Plan) -> Result<(), String> {
        const TESTS: [&str; 16] = [
            "J1", "J2", "J3", "J4", "R1", "R2", "R3", "R4", "R5", "R6", "R7", "R8", "R9", "R10",
            "R11", "R12",
        ];
        if plan.cases.is_empty() || plan.cases.len() > 64 || plan.cases.len() != self.cases.len() {
            return Err("missing or excessive cases".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut outcomes = vec![self.cleanup.as_str()];
        for (want, got) in plan.cases.iter().zip(&self.cases) {
            if !TESTS.contains(&want.test.as_str())
                || !valid_id(&want.case)
                || !seen.insert((&want.test, &want.case))
                || !valid_id(&want.expected)
                || want.expected == "unavailable"
                || want.test != got.test
                || want.case != got.case
                || want.expected != got.expected
                || !valid_set(&want.expected_pending)
                || !valid_set(&got.pending)
                || !valid_id(&got.observed)
            {
                return Err("invalid or duplicate case, expectation or pending set".into());
            }
            let matches = want.expected == got.observed
                && want.expected_pending.len() == got.pending.len()
                && want
                    .expected_pending
                    .iter()
                    .all(|id| got.pending.contains(id));
            let consistent = match got.result.as_str() {
                "not-run" | "incomplete" => got.observed == "unavailable" && got.pending.is_empty(),
                "passed" => matches,
                "failed" => !matches && got.observed != "unavailable",
                _ => false,
            };
            if !consistent {
                return Err("case outcome contradicts observations".into());
            }
            outcomes.push(&got.result);
        }
        if !matches!(
            self.cleanup.as_str(),
            "passed" | "failed" | "incomplete" | "not-run"
        ) {
            return Err("invalid cleanup outcome".into());
        }
        let required = if outcomes.contains(&"failed") {
            "failed"
        } else if outcomes.iter().all(|v| *v == "passed") {
            "passed"
        } else if outcomes.iter().all(|v| *v == "not-run") {
            "not-run"
        } else {
            "incomplete"
        };
        if self.result != required {
            return Err("incorrect run outcome".into());
        }
        Ok(())
    }
}
