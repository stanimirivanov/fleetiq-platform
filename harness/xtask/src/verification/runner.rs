//! Group execution continues independent checks and never promotes a skip.

use std::{path::Path, time::Instant};

use super::{
    catalogue::{Check, Group},
    evidence,
    process::System,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Passed,
    Failed { exit_code: Option<i32> },
    NotRun { reason: String },
}

/// The small process boundary permits deterministic failure fixtures without
/// replacing the actual commands, prerequisites, or inventory in production.
pub(super) trait Executor {
    fn prerequisite(&mut self, check: &Check) -> Result<(), String>;
    fn execute(&mut self, check: &Check) -> Outcome;
}

pub(super) struct ResultEntry {
    pub(super) check: &'static Check,
    pub(super) outcome: Outcome,
    pub(super) elapsed_ms: u128,
}

fn evaluate(checks: &[&'static Check], executor: &mut impl Executor) -> Vec<ResultEntry> {
    checks
        .iter()
        .map(|check| {
            let started = Instant::now();
            let outcome = match executor.prerequisite(check) {
                Ok(()) => executor.execute(check),
                Err(reason) => Outcome::NotRun { reason },
            };
            println!(
                "{}: {}",
                check.id,
                match &outcome {
                    Outcome::Passed => "passed",
                    Outcome::Failed { .. } => "failed",
                    Outcome::NotRun { .. } => "not run",
                }
            );
            if let Outcome::NotRun { reason } = &outcome {
                println!("  {reason}");
            }
            ResultEntry {
                check,
                outcome,
                elapsed_ms: started.elapsed().as_millis(),
            }
        })
        .collect()
}

fn scheduled(
    checks: &[&'static Check],
    overlap: bool,
    executor: &mut (impl Executor + Clone + Send),
) -> Vec<ResultEntry> {
    if !overlap {
        return evaluate(checks, executor);
    }

    acceptance(checks, executor, parallel)
}

fn acceptance<E: Executor>(
    checks: &[&'static Check],
    executor: &mut E,
    start_lanes: impl FnOnce(&[&'static Check], &mut E) -> std::io::Result<Vec<ResultEntry>>,
) -> Vec<ResultEntry> {
    let Some((structural, rest)) = checks.split_first_chunk::<2>() else {
        return evaluate(checks, executor);
    };
    if structural.map(|check| check.id) != ["repository", "architecture"] {
        return evaluate(checks, executor);
    }
    let mut results = evaluate(structural, executor);

    match start_lanes(rest, executor) {
        Ok(entries) => results.extend(entries),
        Err(error) => {
            eprintln!("cannot start verification worker ({error}), continuing serially");
            results.extend(evaluate(rest, executor));
        }
    }
    results
}

// Only worker creation may return an error. Once either lane starts,
// check failures are outcomes and must never trigger a second execution.
fn parallel(
    checks: &[&'static Check],
    executor: &mut (impl Executor + Clone + Send),
) -> std::io::Result<Vec<ResultEntry>> {
    // One compiler owns Cargo's target and the online SQLx connection. Only
    // compiled, non-Cargo sensors may run beside it. New checks stay exclusive.
    let (metadata, exclusive): (Vec<_>, Vec<_>) = checks.iter().copied().partition(|check| {
        matches!(
            check.id,
            "migrations" | "secrets" | "secret-fixtures" | "sql-style"
        )
    });
    let (compiler, remaining): (Vec<_>, Vec<_>) = exclusive
        .into_iter()
        .partition(|check| check.id == "clippy");
    let mut worker = executor.clone();
    let mut entries = std::thread::scope(|scope| {
        let handle =
            std::thread::Builder::new().spawn_scoped(scope, || evaluate(&compiler, &mut worker))?;
        let mut entries = evaluate(&metadata, executor);
        entries.extend(
            handle
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
        );
        Ok::<_, std::io::Error>(entries)
    })?;
    entries.extend(evaluate(&remaining, executor));
    entries.sort_by_key(|entry| checks.iter().position(|check| check.id == entry.check.id));
    Ok(entries)
}

pub(super) fn run(
    root: &Path,
    group: Group,
    base: Option<&str>,
    serial: bool,
) -> Result<bool, String> {
    let checks: Vec<_> = group.checks().collect();
    let mut system = System::new(root, base, &checks);
    let entries = scheduled(&checks, group == Group::Acceptance && !serial, &mut system);
    let (passed, report) = system.finish(group, &entries);
    let path = evidence::write(root, group, &report)?;
    println!("verification evidence: {path}");
    if !passed {
        eprintln!("verification incomplete: inspect failed/not-run entries; no acceptance pass");
    }
    Ok(passed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verification::catalogue::CHECKS;

    #[test]
    fn acceptance_overlaps_only_independent_sensors_and_joins_before_exclusive_checks() {
        use std::{
            sync::{Arc, Condvar, Mutex},
            time::Duration,
        };

        #[derive(Clone)]
        struct Probe {
            fixture: Fixture,
            rendezvous: Arc<(Mutex<usize>, Condvar)>,
            completed: Arc<Mutex<Vec<&'static str>>>,
        }
        impl Executor for Probe {
            fn prerequisite(&mut self, check: &Check) -> Result<(), String> {
                self.fixture.prerequisite(check)
            }
            fn execute(&mut self, check: &Check) -> Outcome {
                match check.id {
                    "clippy" | "migrations" => {
                        assert!(
                            self.completed
                                .lock()
                                .unwrap()
                                .starts_with(&["repository", "architecture"])
                        );
                        let (count, ready) = &*self.rendezvous;
                        let mut started = count.lock().unwrap();
                        *started += 1;
                        ready.notify_all();
                        let (started, _) = ready
                            .wait_timeout_while(started, Duration::from_secs(5), |n| *n < 2)
                            .unwrap();
                        assert_eq!(*started, 2, "expected overlapping checks");
                    }
                    "repository" | "architecture" | "secret-fixtures" | "sql-style" => (),
                    _ => assert!(self.completed.lock().unwrap().contains(&"clippy")),
                }
                self.completed.lock().unwrap().push(check.id);
                self.fixture.execute(check)
            }
        }

        let mut serial = Fixture {
            blocked: Some("secrets"),
            failures: vec!["clippy"],
            executed: vec![],
        };
        let mut probe = Probe {
            fixture: serial.clone(),
            rendezvous: Arc::default(),
            completed: Arc::default(),
        };
        let checks: Vec<_> = Group::Acceptance.checks().collect();
        let results = scheduled(&checks, true, &mut probe);
        let baseline = scheduled(&checks, false, &mut serial);
        assert!(
            results
                .iter()
                .map(|r| (r.check.id, &r.outcome))
                .eq(baseline.iter().map(|r| (r.check.id, &r.outcome)))
        );
        assert!(
            serial.executed.iter().copied().eq(Group::Acceptance
                .checks()
                .map(|check| check.id)
                .filter(|id| *id != "secrets"))
        );
        let mut completed = probe.completed.lock().unwrap();
        completed.sort_unstable();
        serial.executed.sort_unstable();
        assert_eq!(*completed, serial.executed);
    }

    #[test]
    fn unavailable_worker_runs_the_inventory_once_without_repeating_structural_checks() {
        let checks: Vec<_> = Group::Acceptance.checks().collect();
        let mut fixture = Fixture {
            blocked: Some("secrets"),
            failures: vec!["repository", "clippy"],
            executed: vec![],
        };
        let results = acceptance(&checks, &mut fixture, |_, fixture| {
            assert_eq!(fixture.executed, ["repository", "architecture"]);
            Err(std::io::ErrorKind::WouldBlock.into())
        });
        assert!(
            fixture.executed.iter().copied().eq(checks
                .iter()
                .map(|check| check.id)
                .filter(|id| *id != "secrets"))
        );
        assert!(
            results
                .iter()
                .map(|entry| entry.check.id)
                .eq(checks.iter().map(|check| check.id))
        );
        for entry in results {
            match entry.check.id {
                "repository" | "clippy" => assert_eq!(
                    entry.outcome,
                    Outcome::Failed {
                        exit_code: Some(17)
                    }
                ),
                "secrets" => assert!(matches!(entry.outcome, Outcome::NotRun { .. })),
                _ => assert_eq!(entry.outcome, Outcome::Passed),
            }
        }
    }

    #[derive(Clone)]
    struct Fixture {
        blocked: Option<&'static str>,
        failures: Vec<&'static str>,
        executed: Vec<&'static str>,
    }

    impl Executor for Fixture {
        fn prerequisite(&mut self, check: &Check) -> Result<(), String> {
            if self.blocked == Some(check.id) {
                Err("required fixture tool is unavailable".into())
            } else {
                Ok(())
            }
        }
        fn execute(&mut self, check: &Check) -> Outcome {
            self.executed.push(check.id);
            if self.failures.contains(&check.id) {
                Outcome::Failed {
                    exit_code: Some(17),
                }
            } else {
                Outcome::Passed
            }
        }
    }

    #[test]
    fn missing_prerequisite_never_executes_or_passes_and_independent_checks_continue() {
        let checks: Vec<_> = CHECKS.iter().take(3).collect();
        let mut fixture = Fixture {
            blocked: Some(checks[1].id),
            failures: vec![],
            executed: vec![],
        };
        let results = evaluate(&checks, &mut fixture);
        assert!(matches!(results[1].outcome, Outcome::NotRun { .. }));
        assert_eq!(fixture.executed, vec![checks[0].id, checks[2].id]);
        assert_eq!(results[2].outcome, Outcome::Passed);
    }

    #[test]
    fn failed_exit_remains_failed_without_retry_and_later_checks_continue() {
        let checks: Vec<_> = CHECKS.iter().take(2).collect();
        let mut fixture = Fixture {
            blocked: None,
            failures: vec![checks[0].id],
            executed: vec![],
        };
        let results = evaluate(&checks, &mut fixture);
        assert_eq!(
            results[0].outcome,
            Outcome::Failed {
                exit_code: Some(17)
            }
        );
        assert_eq!(results[1].outcome, Outcome::Passed);
        assert_eq!(fixture.executed.len(), 2);
    }

    #[test]
    fn signal_termination_has_no_invented_numeric_exit_code() {
        assert_eq!(
            evidence::outcome(&Outcome::Failed { exit_code: None })["exit_code"],
            serde_json::Value::Null
        );
    }
}
