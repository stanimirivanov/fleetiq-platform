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
mod error;
use error::{Failure, Reason};

type Measurement<T> = Result<T, Reason>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    let report = report(pairs, github::read).map_err(|error| error.to_string())?;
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
            .ok_or(Reason::Incomplete)?;
        let end = self
            .completed_at
            .as_deref()
            .and_then(timestamp)
            .ok_or(Reason::Incomplete)?;
        if end < start {
            return Err(Reason::Inconsistent);
        }
        Ok(Interval { start, end })
    }
}

impl Interval {
    fn seconds(&self) -> i64 {
        self.end - self.start
    }
}

fn metadata(
    Attempt { id, number }: Attempt,
    read: &impl Fn(&str) -> Measurement<String>,
) -> Measurement<(WorkflowRun, Page, i64)> {
    let path = format!("runs/{id}/attempts/{number}");
    let run: WorkflowRun = serde_json::from_str(&read(&path)?).map_err(|_| Reason::Incomplete)?;
    if run.id != id || run.run_attempt != number {
        return Err(Reason::Inconsistent);
    }
    let page: Page = serde_json::from_str(&read(&format!("{path}/jobs?per_page=100"))?)
        .map_err(|_| Reason::Incomplete)?;
    if run.status != "completed"
        || run.conclusion != "success"
        || page.total_count != page.jobs.len()
        || !valid_sha(&run.head_sha)
    {
        return Err(Reason::Incomplete);
    }
    let created = timestamp(&run.created_at).ok_or(Reason::Incomplete)?;
    let origin = if number == 1 {
        created
    } else {
        run.run_started_at
            .as_deref()
            .and_then(timestamp)
            .ok_or(Reason::Incomplete)?
    };
    if origin < created {
        return Err(Reason::Inconsistent);
    }
    Ok((run, page, origin))
}

fn report(pairs: &[Attempt], read: impl Fn(&str) -> Measurement<String>) -> Result<Value, Failure> {
    let mut runs = Vec::new();
    let mut total = 0_u32;
    for &attempt in pairs {
        let Attempt { id, number } = attempt;
        let failure = |role, reason| Failure {
            attempt,
            role,
            reason,
        };
        let (run, page, origin) =
            metadata(attempt, &read).map_err(|reason| failure(None, reason))?;
        let tested = match run.event.as_str() {
            "pull_request" => {
                checkout(&run, &page.jobs).ok_or_else(|| failure(Some(TESTS), Reason::Checkout))?
            }
            "push" | "workflow_dispatch" => &run.head_sha,
            _ => return Err(failure(None, Reason::Event)),
        };
        let mut ids = HashSet::new();
        let mut elapsed = 0;
        let mut runner = 0;
        for job in &page.jobs {
            let role = [TESTS, STATIC]
                .into_iter()
                .find(|&name| job.task.name == name);
            if job.run_id != id
                || job.run_attempt != number
                || job.id == 0
                || !ids.insert(job.id)
                || job.task.status != "completed"
            {
                return Err(failure(role, Reason::Inconsistent));
            }
            if job.task.conclusion == "skipped" {
                continue;
            }
            let timing = job
                .task
                .interval()
                .map_err(|reason| failure(role, reason))?;
            if timing.start < origin {
                return Err(failure(role, Reason::Inconsistent));
            }
            elapsed = elapsed.max(timing.end - origin);
            runner += timing.seconds();
        }
        let mut measured = Vec::new();
        for name in [TESTS, STATIC] {
            let job = unique(page.jobs.iter().filter(|j| j.task.name == name))
                .filter(|j| j.task.successful())
                .ok_or_else(|| failure(Some(name), Reason::Job))?;
            measured
                .push(measure(job, origin, &read).map_err(|reason| failure(Some(name), reason))?);
        }
        total = u32::try_from(runner)
            .ok()
            .and_then(|seconds| total.checked_add(seconds))
            .ok_or_else(|| failure(None, Reason::Total))?;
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
    let minutes = f64::from(total) / 60.0;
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
        // ECMAScript \s excludes NEXT LINE and includes the byte order mark.
        && !base.contains(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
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
            return Err(Reason::Inconsistent);
        }
        if !step.successful() {
            return Ok(None);
        }
        let range = step.interval()?;
        if range.start < timing.start || range.end > timing.end {
            return Err(Reason::Inconsistent);
        }
        Ok(Some(range))
    };
    let restore = step("Restore reviewed Rust dependency cache")?.ok_or(Reason::Restore)?;
    let verify = step("Run authoritative Rust verification")?.ok_or(Reason::Verification)?;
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
