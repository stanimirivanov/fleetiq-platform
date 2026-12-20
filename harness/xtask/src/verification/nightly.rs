//! Advisory nightly exploration. Only sanitized evidence leaves the runner.
mod evidence;
mod process;
mod report;

use serde_json::{Value, json};
use std::{
    env,
    process::Command,
    time::{Duration, Instant},
};

const TRUST: &str = "Expected trusted main schedule or replay";
const OWNER: &str = "@stanimirivanov";
const STORE: &str = "Unsafe report directory or unavailable storage";
const REVISION: &str = "Unexpected checkout revision";

fn plan(raw: &str) -> Result<(&'static str, u32), &'static str> {
    let mut event = "local";
    if env::var("GITHUB_ACTIONS").as_deref() == Ok("true") {
        if env::var("GITHUB_REPOSITORY").as_deref() != Ok("stanimirivanov/fleetiq-platform")
            || env::var("GITHUB_REF").as_deref() != Ok("refs/heads/main")
        {
            return Err(TRUST);
        }
        match env::var("GITHUB_EVENT_NAME").as_deref() {
            Ok("schedule") => {
                let id = env::var("GITHUB_RUN_ID")
                    .ok()
                    .and_then(|id| id.parse::<u64>().ok())
                    .ok_or(TRUST)?;
                let offset = u32::try_from(id % 2_000_000_000).map_err(|_| TRUST)?;
                return Ok(("schedule", 1000 + 2 * offset));
            }
            Ok("workflow_dispatch") => event = "workflow_dispatch",
            _ => return Err(TRUST),
        }
    }
    let seed = raw
        .parse::<u32>()
        .ok()
        .filter(|n| (1..u32::MAX).contains(n) && n.to_string() == raw)
        .ok_or("Expected a decimal base seed in 1..4294967294")?;
    Ok((event, seed))
}

fn revision() -> Result<String, &'static str> {
    let git = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .map_err(|_| REVISION)?;
    let revision = std::str::from_utf8(&git.stdout)
        .map_err(|_| REVISION)?
        .trim();
    if !git.status.success()
        || revision.len() != 40
        || !revision
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        || env::var_os("GITHUB_SHA").is_some_and(|sha| sha != revision)
    {
        return Err(REVISION);
    }
    Ok(revision.to_owned())
}

pub(crate) fn run(raw: &str) -> Result<(), &'static str> {
    let report = report::Report::prepare().map_err(|_| STORE)?;
    let (event, base) = plan(raw)?;
    let revision = revision()?;
    println!("Replay {revision} with cargo xtask nightly-models {base} (owner {OWNER})");
    let mut runs = Vec::new();
    let checkpoint = |status: &str, runs: &[Value]| {
        report
            .write(&json!({
                "revision":revision, "event":event, "owner":OWNER, "base_seed":base,
                "cases_per_property":256, "status":status, "runs":runs
            }))
            .map_err(|_| STORE)
    };
    for seed in [base, base + 1] {
        for suite in [Suite::StrictText(seed), Suite::Aggregate(seed)] {
            checkpoint("incomplete", &runs)?;
            runs.push(execute(suite));
        }
    }
    checkpoint("incomplete", &runs)?;
    runs.push(execute(Suite::FirstReceipt));
    if runs.iter().all(|run| run["ok"] == true) {
        checkpoint("passed", &runs)
    } else {
        checkpoint("failed", &runs)?;
        Err("Nightly models failed; inspect sanitized report")
    }
}

#[derive(Clone, Copy)]
enum Suite {
    StrictText(u32),
    Aggregate(u32),
    FirstReceipt,
}

impl Suite {
    fn name(self) -> &'static str {
        match self {
            Self::StrictText(_) => "strict_text_properties",
            Self::Aggregate(_) => "aggregate_properties",
            Self::FirstReceipt => "accepted_message_log",
        }
    }

    fn seed(self) -> Option<u32> {
        match self {
            Self::StrictText(seed) | Self::Aggregate(seed) => Some(seed),
            Self::FirstReceipt => None,
        }
    }

    fn budget(self) -> u64 {
        match self {
            Self::StrictText(_) | Self::Aggregate(_) => 240,
            Self::FirstReceipt => 720,
        }
    }

    fn cargo(self, list: bool) -> Command {
        let mut cmd = Command::new("cargo");
        let package = match self {
            Self::StrictText(_) | Self::Aggregate(_) => "fleetiq-domain",
            Self::FirstReceipt => "fleetiq-postgres",
        };
        cmd.args([
            "test",
            "--locked",
            "-p",
            package,
            "--test",
            self.name(),
            "--",
        ]);
        if list {
            cmd.arg("--list");
        } else {
            cmd.args(["--nocapture", "--test-threads=1"]);
        }
        for (name, _) in env::vars_os() {
            if name.as_encoded_bytes().starts_with(b"HEGEL_")
                || name.as_encoded_bytes().starts_with(b"FLEETIQ_HEGEL_")
            {
                cmd.env_remove(name);
            }
        }
        if let Some(seed) = self.seed() {
            cmd.env("FLEETIQ_HEGEL_SEED", seed.to_string())
                .env("HEGEL_STATISTICS", "1");
        } else {
            cmd.args(["--ignored", "first_receipt_trace::"]);
        }
        cmd
    }
}

fn execute(suite: Suite) -> Value {
    let budget = suite.budget();
    let start = Instant::now();
    let deadline = start + Duration::from_secs(budget);
    let mut phase = "discovery";
    let result = process::capture(suite.cargo(true), deadline).and_then(|(code, listing)| {
        if code != 0 {
            return Ok((code, json!({}), vec!["nonzero_exit"]));
        }
        phase = "execution";
        let (code, body) = process::capture(suite.cargo(false), deadline)?;
        let (mut reasons, cases) = evidence::evaluate(suite, &listing, &body);
        if code != 0 {
            reasons.push("nonzero_exit");
        }
        Ok((code, cases, reasons))
    });
    let seconds = start.elapsed().as_secs_f64();
    let (status, exit, cases, reasons) = match result {
        Ok((code, cases, reasons)) => {
            let status = if reasons.is_empty() {
                "passed"
            } else {
                "failed"
            };
            (status, Some(code), cases, reasons)
        }
        Err(failure) => {
            let (status, reason) = failure.report();
            (status, None, json!({}), vec![reason])
        }
    };
    let ok = reasons.is_empty();
    let seed = suite.seed();
    let suite = suite.name();
    println!("{suite} {seed:?} ok={ok} {seconds:.3} seconds");
    json!({
        "suite":suite, "seed":seed, "timeout_seconds":budget, "exit":exit,
        "seconds":seconds, "ok":ok, "cases":cases, "phase":phase, "status":status, "reasons":reasons
    })
}
