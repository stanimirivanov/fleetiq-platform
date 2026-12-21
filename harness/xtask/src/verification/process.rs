//! Process and prerequisite checks; environment values never enter evidence.

mod toolchain;

use std::{
    collections::BTreeMap,
    env,
    ffi::OsStr,
    path::Path,
    process::{Command, Stdio},
};

use serde_json::{Map, Value, json};

use super::{
    catalogue::{Check, Group, Prerequisite, Tool},
    ci, evidence, isolation,
    runner::{Executor, Outcome, ResultEntry},
};

#[derive(Clone)]
pub(super) struct System<'a> {
    root: &'a Path,
    context: Result<Context, String>,
    base: Result<Option<String>, String>,
    tools: BTreeMap<&'static str, Result<String, String>>,
    wiring: Result<(), String>,
    coverage: Option<Value>,
    mutation: Option<Value>,
}

#[derive(Clone)]
struct Context {
    head: String,
    dirty: bool,
}

fn required_tools(check: &Check) -> impl Iterator<Item = &Tool> {
    check
        .tools
        .iter()
        .filter(|&&tool| tool != Tool::Curl || super::fizzbee::local_archive().is_none())
}

impl<'a> System<'a> {
    pub(super) fn new(root: &'a Path, base: Option<&str>, checks: &[&Check]) -> Self {
        let wiring = ci::check(root);
        let context = context(root);
        let base = base.map_or(Ok(None), |base| {
            crate::migrations::git::resolve_base(root, base)
                .map(Some)
                .map_err(|_| "trusted base unavailable or not an ancestor; fetch history and select the actual event base".into())
        });
        let mut tools = BTreeMap::new();
        for check in checks {
            for tool in required_tools(check) {
                tools
                    .entry(tool.name())
                    .or_insert_with(|| toolchain::probe(root, *tool));
            }
        }
        Self {
            root,
            context,
            base,
            tools,
            wiring,
            coverage: None,
            mutation: None,
        }
    }

    /// HEAD and clean/dirty changes invalidate the group. These observations
    /// deliberately do not pretend to hash already-dirty file contents.
    pub(super) fn finish(&self, group: Group, entries: &[ResultEntry]) -> (bool, Value) {
        self.finish_at(group, entries, &context(self.root))
    }

    fn finish_at(
        &self,
        group: Group,
        entries: &[ResultEntry],
        end: &Result<Context, String>,
    ) -> (bool, Value) {
        let consistency = self.consistency(end).and_then(|()| {
            if group
                .checks()
                .map(|check| check.id)
                .eq(entries.iter().map(|entry| entry.check.id))
            {
                Ok(())
            } else {
                Err("verification results do not match the selected inventory".into())
            }
        });
        let passed =
            consistency.is_ok() && entries.iter().all(|entry| entry.outcome == Outcome::Passed);
        (
            passed,
            self.report(
                group,
                entries,
                passed,
                consistency.err().as_deref(),
                end.as_ref().ok(),
            ),
        )
    }

    fn consistency(&self, end: &Result<Context, String>) -> Result<(), String> {
        let start = self.context.as_ref().map_err(Clone::clone)?;
        let end = end.as_ref().map_err(Clone::clone)?;
        if start.head != end.head || start.dirty != end.dirty {
            return Err("checkout revision or clean/dirty state changed during verification; rerun on stable source".into());
        }
        ci::check(self.root)
    }

    fn report(
        &self,
        group: Group,
        entries: &[ResultEntry],
        passed: bool,
        run_blocker: Option<&str>,
        end: Option<&Context>,
    ) -> Value {
        let source = |context: &Context| json!({ "commit": context.head, "dirty": context.dirty });
        let trusted_base = self.base.as_ref().ok().and_then(Option::as_deref);
        let tool_observations = self
            .tools
            .iter()
            .map(|(name, observation)| {
                json!({
                    "tool": name,
                    "version": observation.as_ref().ok(),
                    "blocker": observation.as_ref().err(),
                })
            })
            .collect();
        let checks = entries
            .iter()
            .map(|entry| {
                let mut value = evidence::inventory_entry(entry.check);
                let adapter = if is_xtask(entry.check) {
                    "current-xtask"
                } else {
                    "external-tool"
                };
                let executed_args = match entry.outcome {
                    Outcome::NotRun { .. } => Value::Null,
                    _ => json!(execution_arguments(entry.check, trusted_base)),
                };
                value.insert("result".into(), evidence::outcome(&entry.outcome));
                value.insert("elapsed_ms".into(), json!(entry.elapsed_ms));
                value.insert("execution_adapter".into(), json!(adapter));
                value.insert("executed_args".into(), executed_args);
                Value::Object(value)
            })
            .collect();
        let mut report: Map<_, _> = [
            ("schema_version", json!(evidence::SCHEMA_VERSION)),
            ("group", json!(group.name())),
            ("complete_pass", json!(passed)),
            ("source", json!(self.context.as_ref().ok().map(source))),
            ("source_at_end", json!(end.map(source))),
            ("trusted_base", json!(trusted_base)),
            ("tool_observations", Value::Array(tool_observations)),
            ("checks", Value::Array(checks)),
            ("run_blocker", json!(run_blocker)),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
        if let Some(coverage) = self.coverage.as_ref().filter(|_| passed) {
            report.insert("application_coverage".into(), coverage.clone());
        }
        if let Some(mutation) = self.mutation.as_ref().filter(|_| passed) {
            report.insert("domain_mutation".into(), mutation.clone());
        }
        Value::Object(report)
    }
}

impl Executor for System<'_> {
    fn prerequisite(&mut self, check: &Check) -> Result<(), String> {
        self.wiring.as_ref().map_err(Clone::clone)?;
        let context = self.context.as_ref().map_err(Clone::clone)?;
        if check.group.mutation_target().is_some() && context.dirty {
            return Err(
                "mutation pilot requires a clean checkout of the revision being measured".into(),
            );
        }
        for tool in required_tools(check) {
            self.tools
                .get(tool.name())
                .ok_or_else(|| format!("no verification observation for {}", tool.name()))?
                .as_ref()
                .map_err(Clone::clone)?;
        }
        for prerequisite in check.prerequisites {
            match prerequisite {
                Prerequisite::ObjectStoreFixture => {
                    let host = Command::new("timeout")
                        .args([
                            "--kill-after=2",
                            "10",
                            "docker",
                            "context",
                            "inspect",
                            "--format",
                            "{{.Endpoints.docker.Host}}",
                        ])
                        .output()
                        .ok()
                        .filter(|o| o.status.success())
                        .and_then(|o| String::from_utf8(o.stdout).ok());
                    let valid = host.as_ref().is_some_and(|h| {
                        h.trim().starts_with("unix:///")
                            && env::var("DOCKER_HOST").ok().is_none_or(|v| v == h.trim())
                    });
                    if !valid {
                        return Err("archive qualification requires GNU timeout and the selected local Linux Docker engine".into());
                    }
                    let linux = Command::new("timeout")
                        .args([
                            "--kill-after=2",
                            "10",
                            "docker",
                            "info",
                            "--format",
                            "{{.OSType}}",
                        ])
                        .output()
                        .is_ok_and(|o| o.status.success() && o.stdout == b"linux\n");
                    if !linux {
                        return Err("archive qualification requires GNU timeout and the selected local Linux Docker engine".into());
                    }
                }
                Prerequisite::FizzbeeHost => {
                    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
                        return Err("FizzBee verification requires Linux x86-64".into());
                    }
                }
                Prerequisite::LinuxWorkers => {
                    if !cfg!(target_os = "linux") {
                        return Err("release worker checks require a Linux host".into());
                    }
                }
                Prerequisite::TrustedBase => {
                    if self.base.as_ref().map_err(Clone::clone)?.is_none() {
                        return Err("explicit trusted base required; use --base with the current published/event base".into());
                    }
                }
                Prerequisite::Database => database_prerequisite(
                    env::var_os("DATABASE_URL").is_some_and(|value| !value.is_empty()),
                    env::var_os("SQLX_OFFLINE").is_some(),
                )?,
                Prerequisite::NextestConfiguration => super::nextest::check(self.root)?,
                Prerequisite::OpenapiDependencies => {
                    if !self.root.join("node_modules/.bin/redocly").is_file() {
                        return Err(
                            "locked OpenAPI tools unavailable; run pnpm install --frozen-lockfile"
                                .into(),
                        );
                    }
                }
            }
        }
        Ok(())
    }

    fn execute(&mut self, check: &Check) -> Outcome {
        let args = execution_arguments(check, self.base.as_ref().ok().and_then(Option::as_deref));
        if is_xtask(check) {
            // Reuse the built executable to avoid a recursive rebuild. Launch the
            // exact compiled task instead of recursively invoking cargo run.
            match env::current_exe() {
                Ok(executable) => {
                    execute_command(Command::new(executable).current_dir(self.root).args(&args))
                }
                Err(_) => Outcome::NotRun {
                    reason: "compiled xtask executable is unavailable".into(),
                },
            }
        } else if check.id == "coverage" {
            let mut command = Command::new(check.program);
            command.current_dir(self.root).args(&args);
            super::nextest::isolate(&mut command);
            isolate_cargo_context(&mut command);
            match command
                .env("RUSTFLAGS", "-D warnings")
                .env("LLVM_PROFILE_FILE_NAME", "fleetiq-%8m.profraw")
                .stderr(Stdio::inherit())
                .output()
            {
                Ok(output) if output.status.success() => {
                    match super::coverage::summarize(self.root, &output.stdout) {
                        Ok(coverage) => {
                            self.coverage = Some(coverage);
                            Outcome::Passed
                        }
                        Err(reason) => {
                            eprintln!("coverage baseline unavailable: {reason}");
                            Outcome::Failed { exit_code: None }
                        }
                    }
                }
                Ok(output) => Outcome::Failed {
                    exit_code: output.status.code(),
                },
                Err(_) => Outcome::NotRun {
                    reason: "could not start pinned cargo-llvm-cov".into(),
                },
            }
        } else if let Some(target) = check.group.mutation_target() {
            let mut command = Command::new(check.program);
            command.current_dir(self.root).args(&args);
            isolate_cargo_context(&mut command);
            match super::mutation::run(self.root, &mut command, target) {
                Ok(mutation) => {
                    self.mutation = Some(mutation);
                    Outcome::Passed
                }
                Err(outcome) => outcome,
            }
        } else if check.id == "tests" {
            let mut command = Command::new(check.program);
            command.current_dir(self.root).args(&args);
            super::nextest::isolate(&mut command);
            let measurements =
                match super::measurements::Measurements::prepare(self.root, &mut command) {
                    Ok(run) => run,
                    Err(reason) => return Outcome::NotRun { reason },
                };
            let outcome = execute_command(&mut command);
            if outcome == Outcome::Passed
                && let Err(reason) = measurements.verify()
            {
                eprintln!("{reason}");
                return Outcome::Failed { exit_code: None };
            }
            outcome
        } else if check.id == "sensor-tests" {
            let mut command = Command::new(check.program);
            command.current_dir(self.root).args(&args);
            // Hooks in linked worktrees export absolute Git paths. Fixture Git
            // processes must discover their own repositories and indexes.
            crate::migrations::git::isolate_repository(&mut command);
            execute_command(&mut command)
        } else {
            run_external(
                check,
                Command::new(check.program)
                    .current_dir(self.root)
                    .args(&args),
            )
        }
    }
}

fn arguments(check: &Check, base: Option<&str>) -> Vec<String> {
    check
        .args
        .iter()
        .map(|argument| {
            if *argument == "@base" {
                base.unwrap_or_default().to_owned()
            } else {
                (*argument).to_owned()
            }
        })
        .collect()
}

fn is_xtask(check: &Check) -> bool {
    check.program == "cargo" && check.args.first() == Some(&"xtask")
}

fn execution_arguments(check: &Check, base: Option<&str>) -> Vec<String> {
    let mut args = arguments(check, base);
    if is_xtask(check) {
        args.remove(0);
    }
    args
}
fn database_prerequisite(url_present: bool, offline_present: bool) -> Result<(), String> {
    if !url_present {
        return Err("DATABASE_URL is unset/empty; configure fully migrated PostgreSQL 18.6; credentials are never recorded".into());
    }
    if offline_present {
        return Err("SQLX_OFFLINE is set; unset it for online PostgreSQL acceptance checks".into());
    }
    Ok(())
}

pub(super) fn require_checkout_index(root: &Path, selected: Option<&OsStr>) -> Result<(), String> {
    let Some(selected) = selected else {
        return Ok(());
    };
    // The sensors deliberately ignore alternate indexes. A hook must not
    // report a pass for a different index from the one Git will commit.
    let index = crate::migrations::git::command(root)
        .args(["rev-parse", "--git-path", "index"])
        .output()
        .map_err(|_| "Git checkout index is unavailable; verification did not run")?;
    let expected = std::str::from_utf8(&index.stdout)
        .ok()
        .and_then(|path| path.strip_suffix('\n'))
        .filter(|path| index.status.success() && !path.is_empty())
        .ok_or("Git checkout index is unavailable; verification did not run")?;
    match (
        root.join(expected).canonicalize(),
        root.join(selected).canonicalize(),
    ) {
        (Ok(expected), Ok(selected)) if expected == selected => Ok(()),
        _ => Err("commit stage requires the checkout's regular Git index; stage changes with git add and run git commit without -a or path arguments".into()),
    }
}

fn context(root: &Path) -> Result<Context, String> {
    let head = crate::migrations::git::command(root)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .map_err(|_| "Git checkout metadata is unavailable")?;
    let head_text = std::str::from_utf8(&head.stdout).unwrap_or_default().trim();
    if !head.status.success() || !valid_hash(head_text) {
        return Err("Git checkout metadata is unavailable; use a real checkout with HEAD".into());
    }
    let status = crate::migrations::git::command(root)
        .args(["status", "--porcelain=v1", "-z", "--untracked-files=normal"])
        .output()
        .map_err(|_| "Git worktree state is unavailable")?;
    if !status.status.success() {
        return Err("Git worktree state is unavailable".into());
    }
    Ok(Context {
        head: head_text.to_owned(),
        dirty: !status.stdout.is_empty(),
    })
}

fn valid_hash(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Standard tool output stays on the console; it is not copied into artifacts.
/// Dynamic Git references are resolved before execution and passed directly to cargo.
fn run_external(check: &Check, command: &mut Command) -> Outcome {
    if !check.tools.contains(&Tool::Deny) {
        return execute_command(command);
    }

    // Cargo can reuse a cached index when the locked crates are already
    // downloaded. cargo-deny reads yank status from that index, so start
    // with an empty Cargo home even when the caller's cache is warm.
    let audit_home = match isolation::Scratch::create("deny-cargo-home") {
        Ok(home) => home,
        Err(reason) => return Outcome::NotRun { reason },
    };
    execute_command(command.env("CARGO_HOME", &audit_home.0))
}

fn execute_command(command: &mut Command) -> Outcome {
    isolate_cargo_context(command);
    match command
        .env("RUSTFLAGS", "-D warnings")
        .env("RUSTDOCFLAGS", "-D warnings")
        .status()
    {
        Ok(status) if status.success() => Outcome::Passed,
        Ok(status) => Outcome::Failed {
            exit_code: status.code(),
        },
        Err(_) => Outcome::NotRun {
            reason: "could not start the inventoried command; check pinned tool installation"
                .into(),
        },
    }
}

/// Cargo run injects its own package metadata. cargo-machete uses that metadata
/// to distinguish Cargo subcommand arguments from cargo-run arguments; leaking
/// it makes even a valid version probe fail. Remove only invocation metadata,
/// preserving the selected toolchain, jobserver, database, and caller options.
fn isolate_cargo_context(command: &mut Command) {
    for (name, _) in env::vars_os() {
        let normalized = name.to_string_lossy().to_ascii_uppercase();
        if normalized.starts_with("CARGO_PKG_")
            || matches!(
                normalized.as_str(),
                "CARGO_MANIFEST_DIR"
                    | "CARGO_MANIFEST_PATH"
                    | "CARGO_PRIMARY_PACKAGE"
                    | "CARGO_BIN_NAME"
            )
        {
            command.env_remove(name);
        }
    }
    // Also isolate explicitly configured fixture/launcher metadata rather than
    // requiring global environment mutation in parallel tests.
    for name in [
        "CARGO_PKG_NAME",
        "CARGO_MANIFEST_DIR",
        "CARGO_MANIFEST_PATH",
        "CARGO_PRIMARY_PACKAGE",
        "CARGO_BIN_NAME",
    ] {
        command.env_remove(name);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_stage_requires_the_regular_checkout_index() {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
        let git = crate::migrations::git::command(root)
            .args(["rev-parse", "--git-path", "index"])
            .output()
            .unwrap();
        assert!(git.status.success());
        let regular = std::str::from_utf8(&git.stdout)
            .unwrap()
            .strip_suffix('\n')
            .unwrap();
        assert!(require_checkout_index(root, None).is_ok());
        assert!(require_checkout_index(root, Some(regular.as_ref())).is_ok());
        let alternate = format!("{regular}.lock");
        assert!(
            require_checkout_index(root, Some(alternate.as_ref()))
                .unwrap_err()
                .contains("stage changes with git add")
        );
    }

    #[test]
    fn database_url_presence_is_not_a_database_test_and_offline_cannot_replace_online_checks() {
        assert!(database_prerequisite(false, false).is_err());
        assert!(database_prerequisite(true, true).is_err());
        assert!(database_prerequisite(true, false).is_ok());
    }

    #[test]
    fn base_argument_uses_resolved_commit_without_shell_interpolation() {
        let check = super::super::catalogue::CHECKS
            .iter()
            .find(|check| check.id == "migrations")
            .unwrap();
        let args = arguments(check, Some("1234567890123456789012345678901234567890"));
        assert_eq!(
            args.last().unwrap(),
            "1234567890123456789012345678901234567890"
        );
        assert!(
            !args
                .iter()
                .any(|arg| arg == "origin/main" || arg == "@base")
        );
    }

    #[test]
    fn cargo_run_package_metadata_cannot_change_external_subcommand_interpretation() {
        let mut command = Command::new("cargo");
        command
            .env("CARGO_PKG_NAME", "fleetiq-xtask")
            .env("CARGO_MANIFEST_DIR", "launcher")
            .env("CARGO_BIN_NAME", "fleetiq-xtask")
            .env("DATABASE_URL", "fixture-connection")
            .env("RUSTUP_TOOLCHAIN", "1.100.1");
        isolate_cargo_context(&mut command);
        let overrides: BTreeMap<_, _> = command.get_envs().collect();
        assert_eq!(overrides[std::ffi::OsStr::new("CARGO_PKG_NAME")], None);
        assert_eq!(overrides[std::ffi::OsStr::new("CARGO_MANIFEST_DIR")], None);
        assert_eq!(overrides[std::ffi::OsStr::new("CARGO_BIN_NAME")], None);
        assert_eq!(
            overrides[std::ffi::OsStr::new("DATABASE_URL")],
            Some(std::ffi::OsStr::new("fixture-connection"))
        );
        assert_eq!(
            overrides[std::ffi::OsStr::new("RUSTUP_TOOLCHAIN")],
            Some(std::ffi::OsStr::new("1.100.1"))
        );
    }
    #[test]
    fn compiled_task_invocations_cannot_trigger_a_nested_cargo_rebuild() {
        let task = super::super::catalogue::CHECKS
            .iter()
            .find(|check| check.id == "migrations")
            .unwrap();
        assert!(is_xtask(task));
        assert_eq!(
            execution_arguments(task, Some("resolved")),
            ["migrations", "--base", "resolved"]
        );
        let external = super::super::catalogue::CHECKS
            .iter()
            .find(|check| check.id == "sensor-tests")
            .unwrap();
        assert!(!is_xtask(external));
        assert_eq!(
            execution_arguments(external, None),
            arguments(external, None)
        );
    }
    #[test]
    fn missing_gzip_blocks_model_extraction_before_execution() {
        let (mut system, _) = passing_acceptance_fixture();
        let check = Group::Fizzbee.checks().find(|c| c.id == "fizzbee").unwrap();
        for tool in required_tools(check) {
            system.tools.insert(tool.name(), Ok("1.0".into()));
        }
        system.tools.insert("gzip", Err("gzip unavailable".into()));
        assert_eq!(system.prerequisite(check), Err("gzip unavailable".into()));
    }

    fn passing_acceptance_fixture() -> (System<'static>, Vec<ResultEntry>) {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
        let mut system = System::new(root, None, &[]);
        system.context = Ok(Context {
            head: "b".repeat(40),
            dirty: false,
        });
        let entries: Vec<_> = Group::Acceptance
            .checks()
            .map(|check| ResultEntry {
                check,
                outcome: Outcome::Passed,
                elapsed_ms: 1,
            })
            .collect();
        (system, entries)
    }

    #[test]
    fn changed_source_invalidates_the_pass_and_records_the_exact_rejected_observation() {
        let (system, entries) = passing_acceptance_fixture();
        let start = system.context.as_ref().unwrap();
        let mut changed = start.clone();
        changed.dirty = !start.dirty;
        let (passed, report) = system.finish_at(Group::Acceptance, &entries, &Ok(changed));
        assert!(!passed);
        assert!(report["run_blocker"].as_str().unwrap().contains("changed"));
        assert_eq!(report["source"]["dirty"], start.dirty);
        assert_eq!(report["source_at_end"]["dirty"], !start.dirty);

        let new_head = "a".repeat(40);
        let (passed, report) = system.finish_at(
            Group::Acceptance,
            &entries,
            &Ok(Context {
                head: new_head.clone(),
                dirty: start.dirty,
            }),
        );
        assert!(!passed);
        assert_eq!(report["source_at_end"]["commit"], new_head);
        let (passed, report) = system.finish_at(
            Group::Acceptance,
            &entries,
            &Err("Git checkout metadata is unavailable".into()),
        );
        assert!(!passed);
        assert!(report["source_at_end"].is_null());
    }

    #[test]
    fn acceptance_rejects_missing_duplicate_or_misordered_results() {
        let (system, mut entries) = passing_acceptance_fixture();
        assert!(
            system
                .finish_at(Group::Acceptance, &entries, &system.context)
                .0
        );
        let reject = |entries: &[ResultEntry]| {
            let (passed, report) = system.finish_at(Group::Acceptance, entries, &system.context);
            assert!(!passed);
            assert_eq!(report["complete_pass"], false);
            assert!(
                report["run_blocker"]
                    .as_str()
                    .unwrap()
                    .contains("inventory")
            );
        };
        let last = entries.pop().unwrap();
        reject(&entries);
        entries.push(last);
        entries.swap(0, 1);
        reject(&entries);
        entries[0].check = entries[1].check;
        reject(&entries);
    }

    #[test]
    fn unavailable_user_supplied_base_and_environment_values_never_enter_evidence() {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
        let system = System::new(root, Some("do-not-record-this-invalid-reference"), &[]);
        let (_, report) = system.finish(Group::Architecture, &[]);
        let rendered = serde_json::to_string(&report).unwrap();
        assert!(!rendered.contains("do-not-record-this-invalid-reference"));
        assert!(report["trusted_base"].is_null());
        assert!(report.get("environment").is_none());
        assert!(report.get("stdout").is_none());
        assert!(report.get("stderr").is_none());
        assert_eq!(report["source"]["commit"].as_str().unwrap().len(), 40);
    }
    #[test]
    fn real_process_success_failure_and_missing_executable_are_distinct() {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
        assert_eq!(
            execute_command(Command::new("rustc").current_dir(root).arg("--version")),
            Outcome::Passed
        );
        assert!(matches!(
            execute_command(
                Command::new("rustc")
                    .current_dir(root)
                    .arg("--nonexistent-harness-fixture")
            ),
            Outcome::Failed { .. }
        ));
        assert!(matches!(
            execute_command(Command::new("fleetiq-no-such-fixture-executable").current_dir(root)),
            Outcome::NotRun { .. }
        ));
    }

    #[cfg(unix)]
    #[test]
    fn deny_checks_reject_yanks_even_with_a_stale_caller_index() {
        use super::super::{catalogue::CHECKS, isolation::Scratch};

        let caller = Scratch::create("stale-deny-fixture").unwrap();
        let stale_index = caller.0.join("stale-index");
        std::fs::write(&stale_index, "formerly unyanked").unwrap();
        let used_home = caller.0.join("used-home");
        for id in ["deny", "harness-deny"] {
            let check = CHECKS.iter().find(|check| check.id == id).unwrap();
            // Model cargo-deny's success with stale metadata and rejection after
            // populating an empty Cargo home. Run it at the real process boundary.
            let mut child = Command::new("sh");
            child
                .args([
                    "-ec",
                    r#"if [ -f "$CARGO_HOME/stale-index" ]; then exit 0; fi
test -d "$CARGO_HOME"
test -z "$(ls -A "$CARGO_HOME")"
printf '%s' "$CARGO_HOME" > "$1"
exit 13"#,
                    "deny-fixture",
                ])
                .arg(&used_home)
                .env("CARGO_HOME", &caller.0);
            assert_eq!(
                run_external(check, &mut child),
                Outcome::Failed {
                    exit_code: Some(13)
                }
            );
            let audit_home = std::fs::read_to_string(&used_home).unwrap();
            assert!(!Path::new(&audit_home).exists());
            assert_eq!(
                std::fs::read_to_string(&stale_index).unwrap(),
                "formerly unyanked"
            );
        }
    }
}
