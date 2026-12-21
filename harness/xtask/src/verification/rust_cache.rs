//! Read-only hosted CI measurements. Never forward GitHub responses or diagnostics.

use std::collections::HashSet;

use serde::Deserialize;
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

mod github;
mod logs;
#[cfg(test)]
mod tests;

const TESTS: &str = "Rust application tests";
const STATIC: &str = "Rust static checks";
const INCOMPLETE: &str = "Require a successful attempt with complete job metadata";
const INCONSISTENT: &str = "Inconsistent run or attempt metadata";
type Measurement<T> = Result<T, &'static str>;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Attempt {
    id: u64,
    number: u64,
}

impl std::str::FromStr for Attempt {
    type Err = ();

    fn from_str(pair: &str) -> Result<Self, ()> {
        let positive = |s: &str| {
            if s.starts_with('0') || !s.bytes().all(|c| c.is_ascii_digit()) {
                return Err(());
            }
            s.parse().map_err(|_| ())
        };
        let (id, number) = pair.split_once('/').ok_or(())?;
        Ok(Self {
            id: positive(id)?,
            number: positive(number)?,
        })
    }
}

pub(crate) fn run(pairs: &[Attempt]) -> Result<(), String> {
    let report = report(pairs, github::read)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|_| "cannot format measurements")?
    );
    Ok(())
}

#[derive(Deserialize)]
struct WorkflowRun {
    id: u64,
    run_attempt: u64,
    status: String,
    conclusion: String,
    head_sha: String,
    event: String,
    display_title: Option<String>,
    created_at: String,
    run_started_at: Option<String>,
}

#[derive(Deserialize)]
struct Page {
    total_count: usize,
    jobs: Vec<Job>,
}

#[derive(Deserialize)]
struct Job {
    id: u64,
    run_id: u64,
    run_attempt: u64,
    #[serde(flatten)]
    task: Task,
    #[serde(default)]
    steps: Vec<Task>,
}

#[derive(Deserialize)]
struct Task {
    name: String,
    status: String,
    conclusion: String,
    started_at: Option<String>,
    completed_at: Option<String>,
}

struct Interval {
    start: i64,
    end: i64,
}

fn timestamp(value: &str) -> Option<i64> {
    OffsetDateTime::parse(value, &Rfc3339)
        .ok()
        .map(OffsetDateTime::unix_timestamp)
}

impl Task {
    fn successful(&self) -> bool {
        self.status == "completed" && self.conclusion == "success"
    }

    fn interval(&self) -> Measurement<Interval> {
        let start = self
            .started_at
            .as_deref()
            .and_then(timestamp)
            .ok_or(INCOMPLETE)?;
        let end = self
            .completed_at
            .as_deref()
            .and_then(timestamp)
            .ok_or(INCOMPLETE)?;
        if end < start {
            return Err(INCONSISTENT);
        }
        Ok(Interval { start, end })
    }
}

impl Interval {
    fn seconds(&self) -> i64 {
        self.end - self.start
    }
}

fn report(pairs: &[Attempt], read: impl Fn(&str) -> Measurement<String>) -> Measurement<Value> {
    let mut runs = Vec::new();
    let mut total = 0;
    for &Attempt { id, number } in pairs {
        let path = format!("runs/{id}/attempts/{number}");
        let run: WorkflowRun = serde_json::from_str(&read(&path)?).map_err(|_| INCOMPLETE)?;
        if run.id != id || run.run_attempt != number {
            return Err(INCONSISTENT);
        }
        let page: Page = serde_json::from_str(&read(&format!("{path}/jobs?per_page=100"))?)
            .map_err(|_| INCOMPLETE)?;
        if run.status != "completed"
            || run.conclusion != "success"
            || page.total_count != page.jobs.len()
            || !valid_sha(&run.head_sha)
        {
            return Err(INCOMPLETE);
        }
        let tested = match run.event.as_str() {
            "pull_request" => checkout(&run, &page.jobs).ok_or("Missing tested SHA")?,
            "push" | "workflow_dispatch" => &run.head_sha,
            _ => return Err("Unsupported workflow event"),
        };
        let created = timestamp(&run.created_at).ok_or(INCOMPLETE)?;
        let origin = if number == 1 {
            created
        } else {
            run.run_started_at
                .as_deref()
                .and_then(timestamp)
                .ok_or(INCOMPLETE)?
        };
        if origin < created {
            return Err(INCONSISTENT);
        }
        let mut ids = HashSet::new();
        let mut elapsed = 0;
        let mut runner = 0;
        for job in &page.jobs {
            if job.run_id != id
                || job.run_attempt != number
                || job.id == 0
                || !ids.insert(job.id)
                || job.task.status != "completed"
            {
                return Err(INCONSISTENT);
            }
            if job.task.conclusion == "skipped" {
                continue;
            }
            let timing = job.task.interval()?;
            if timing.start < origin {
                return Err(INCONSISTENT);
            }
            elapsed = elapsed.max(timing.end - origin);
            runner += timing.seconds();
        }
        let mut measured = Vec::new();
        for name in [TESTS, STATIC] {
            let job = unique(page.jobs.iter().filter(|j| j.task.name == name))
                .filter(|j| j.task.successful())
                .ok_or("Missing or ambiguous Rust job")?;
            measured.push(measure(job, origin, &read)?);
        }
        total += runner;
        runs.push(json!({
            "attempt": format!("{id}/{number}"),
            "event": run.event,
            "headSha": run.head_sha,
            "testedSha": tested,
            "elapsedSeconds": elapsed,
            "runnerSeconds": runner,
            "measured": measured,
        }));
    }
    let minutes = f64::from(u32::try_from(total).map_err(|_| "Invalid total runner time")?) / 60.0;
    Ok(json!({"runs":runs,"runnerMinutes":minutes}))
}

fn unique<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let item = items.next()?;
    items.next().is_none().then_some(item)
}

fn valid_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

// Mirror scripts/ci-checkout.mjs. Publication never consumes this report.
fn checkout<'a>(run: &'a WorkflowRun, jobs: &'a [Job]) -> Option<&'a str> {
    let job = unique(jobs.iter().filter(|j| j.task.name == TESTS))?;
    let step = unique(
        job.steps
            .iter()
            .filter(|s| s.name == "Check out source" || s.name.starts_with("FleetIQ PR ")),
    )?;
    if job.run_id != run.id
        || job.run_attempt != run.run_attempt
        || !job.task.successful()
        || !step.successful()
    {
        return None;
    }
    let record = if step.name == "Check out source" {
        run.display_title.as_deref()?
    } else {
        &step.name
    };
    let (number, rest) = record.strip_prefix("FleetIQ PR ")?.split_once(" from ")?;
    let (head, rest) = rest.split_once(" to ")?;
    let (base, sha) = rest.split_once(" at ")?;
    (!number.is_empty()
        && !number.starts_with('0')
        && number.bytes().all(|c| c.is_ascii_digit())
        && valid_sha(head)
        && head == run.head_sha
        && !base.is_empty()
        && !base.contains(|c: char| c.is_whitespace() || c == '\u{feff}')
        && valid_sha(sha))
    .then_some(sha)
}

fn measure(
    job: &Job,
    origin: i64,
    read: &impl Fn(&str) -> Measurement<String>,
) -> Measurement<Value> {
    let timing = job.task.interval()?;
    let step = |name: &str| {
        let mut steps = job.steps.iter().filter(|s| s.name == name);
        let Some(step) = steps.next() else {
            return Ok(None);
        };
        if steps.next().is_some() {
            return Err(INCONSISTENT);
        }
        if !step.successful() {
            return Ok(None);
        }
        let range = step.interval()?;
        if range.start < timing.start || range.end > timing.end {
            return Err(INCONSISTENT);
        }
        Ok(Some(range))
    };
    let restore = step("Restore reviewed Rust dependency cache")?.ok_or("Missing cache step")?;
    let verify = step("Run authoritative Rust verification")?.ok_or("Missing verification")?;
    let post = step("Post Restore reviewed Rust dependency cache")?;
    let log = read(&format!("jobs/{}/logs", job.id))?;
    let evidence = logs::parse(&log, &restore, &verify)?;
    Ok(json!({
        "name": job.task.name,
        "queueSeconds": timing.start - origin,
        "restoreSeconds": restore.seconds(),
        "verificationSeconds": verify.seconds(),
        "postSeconds": post.as_ref().map(Interval::seconds),
        "result": evidence.result,
        "cargoProfiles": evidence.profiles,
        "nextest": evidence.nextest,
    }))
}
