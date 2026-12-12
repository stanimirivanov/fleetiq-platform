//! Seed the frame-consumption control that cargo-mutants cannot generate.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use super::Target;
use crate::verification::{
    isolation::{Scratch, committed_source},
    regular_file,
};

const POLL: &str = ".poll_component_frame(component, budgets.framing(), session_state, input)";
const POLL_CLONE: &str =
    ".poll_component_frame(component, budgets.framing(), session_state, &mut input.clone())";
const CONSUMPTION_ASSERTION: &str = "successful session turn should consume exactly one frame";

pub(super) struct SessionTurn {
    source: PathBuf,
    cargo_target: PathBuf,
}

impl SessionTurn {
    pub(super) fn prepare(root: &Path, scratch: &Scratch) -> Result<Self, String> {
        let source = committed_source(root, scratch)?;
        seeded_file(&source, Target::WasmSessionTurn.file())?;
        let cargo_target = env::var_os("CARGO_TARGET_DIR")
            .filter(|path| !path.is_empty())
            .map_or_else(|| scratch.0.join("target"), |path| root.join(path));
        Ok(Self {
            source,
            cargo_target,
        })
    }

    pub(super) fn configure(&self, command: &mut Command) {
        command
            .current_dir(&self.source)
            // Reuse dependencies built for the baseline in both control builds.
            .env("CARGO_TARGET_DIR", &self.cargo_target)
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTDOCFLAGS")
            .env_remove("RUST_TEST_NOCAPTURE")
            .env("RUSTFLAGS", "-D warnings")
            .env("RUSTDOCFLAGS", "-D warnings");
    }

    pub(super) fn run(
        &self,
        target: Target,
        deadline: Instant,
        receipt: &mut Value,
    ) -> Result<(), &'static str> {
        let file = seeded_file(&self.source, target.file())?;
        let source =
            fs::read_to_string(&file).map_err(|_| "could not read seeded control source")?;
        fs::write(file, replace_poll(&source)?)
            .map_err(|_| "could not write seeded control source")?;

        let build_limit = target
            .build_timeout()
            .parse()
            .map(Duration::from_secs)
            .map_err(|_| "invalid mutation build timeout")?;
        let build = self.cargo_test(target, deadline, build_limit, &["--no-run"])?;
        let outcome = match build.status.code() {
            Some(0) => {
                let test = self.cargo_test(target, deadline, Duration::from_secs(30), &[])?;
                match test.status.code() {
                    Some(0) => SeedOutcome::Missed,
                    Some(101)
                        if String::from_utf8_lossy(&test.stdout)
                            .contains(CONSUMPTION_ASSERTION) =>
                    {
                        SeedOutcome::Caught
                    }
                    Some(124 | 137) => SeedOutcome::TimedOut,
                    _ => {
                        return Err(
                            "seeded suite failed without reaching the unread-byte assertion",
                        );
                    }
                }
            }
            Some(101) => SeedOutcome::Unviable,
            Some(124 | 137) => SeedOutcome::TimedOut,
            _ => return Err("seeded control build did not finish successfully"),
        };
        outcome.record(target, receipt)
    }

    fn cargo_test(
        &self,
        target: Target,
        deadline: Instant,
        limit: Duration,
        extra_args: &[&str],
    ) -> Result<Output, &'static str> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("the whole-run deadline was reached");
        }
        let timeout = remaining.min(limit);
        let seconds = format!("{}.{:09}s", timeout.as_secs(), timeout.subsec_nanos());
        let mut command = Command::new("timeout");
        self.configure(&mut command);
        let output = command
            .args(["--kill-after=5s", &seconds])
            .args([
                "cargo",
                "test",
                "--locked",
                "--all-features",
                "--package",
                target.package(),
                "--test=component_turn",
            ])
            .args(extra_args)
            .stderr(Stdio::inherit())
            .output()
            .map_err(|_| "could not start the bounded seeded control command")?;
        if Instant::now() >= deadline
            || remaining <= limit && matches!(output.status.code(), Some(124 | 137))
        {
            return Err("the whole-run deadline was reached");
        }
        Ok(output)
    }
}

fn seeded_file(root: &Path, relative: &str) -> Result<PathBuf, &'static str> {
    if !fs::symlink_metadata(root).is_ok_and(|metadata| metadata.is_dir()) {
        return Err("seeded control source directory must not be redirected");
    }
    regular_file(root, relative)
        .map_err(|_| "seeded control source must be a regular file without path redirects")
}

fn replace_poll(source: &str) -> Result<String, &'static str> {
    if source.matches(POLL).count() != 1 {
        return Err("seeded frame-consumption control requires exactly one matching poll call");
    }
    Ok(source.replace(POLL, POLL_CLONE))
}

enum SeedOutcome {
    Caught,
    Missed,
    Unviable,
    TimedOut,
}

impl SeedOutcome {
    fn record(self, target: Target, receipt: &mut Value) -> Result<(), &'static str> {
        let (counter, label) = match self {
            Self::Caught => ("caught", "caught by the public unread-byte assertion"),
            Self::Missed => ("missed", "missed"),
            Self::Unviable => ("unviable", "unviable"),
            Self::TimedOut => ("timed_out", "timed out"),
        };
        println!("seeded WASM frame-consumption control: {label}");
        receipt["skipped_frame_consumption_control_caught"] = json!(matches!(self, Self::Caught));
        let name = json!(format!(
            "{}: poll a clone in WasmSandbox::run_component_session_turn",
            target.file()
        ));
        let invalid = "invalid mutation receipt fields for seeded outcome";
        for field in ["selected", counter] {
            let count = receipt[field].as_u64().ok_or(invalid)?;
            receipt[field] = json!(count + 1);
        }
        receipt["selected_mutations"]
            .as_array_mut()
            .ok_or(invalid)?
            .push(name.clone());
        if matches!(self, Self::Missed) {
            receipt["missed_mutations"]
                .as_array_mut()
                .ok_or(invalid)?
                .push(name);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn the_seed_requires_a_regular_file_without_archive_path_redirects() {
        use std::os::unix::fs::symlink;

        let scratch = Scratch::create("mutation-seed-fixture").unwrap();
        let source = scratch.0.join("source");
        let outside = scratch.0.join("outside");
        fs::create_dir_all(source.join("adapter")).unwrap();
        fs::create_dir(&outside).unwrap();
        let session_turn = "adapter/session_turn.rs";
        let source_file = source.join(session_turn);
        let fixture_file = outside.join("session_turn.rs");
        fs::write(&source_file, "ordinary source").unwrap();
        fs::write(&fixture_file, "temporary fixture").unwrap();
        assert_eq!(seeded_file(&source, session_turn).unwrap(), source_file);
        assert!(seeded_file(&source, "adapter").is_err());

        fs::remove_file(&source_file).unwrap();
        symlink(&fixture_file, &source_file).unwrap();
        assert!(seeded_file(&source, session_turn).is_err());
        fs::remove_file(&source_file).unwrap();

        fs::remove_dir(source.join("adapter")).unwrap();
        symlink(&outside, source.join("adapter")).unwrap();
        assert!(seeded_file(&source, session_turn).is_err());
        assert!(seeded_file(&source, "../outside/session_turn.rs").is_err());

        let redirected_source = scratch.0.join("redirected-source");
        symlink(&outside, &redirected_source).unwrap();
        assert!(seeded_file(&redirected_source, "session_turn.rs").is_err());
    }

    #[test]
    fn the_seed_replaces_only_the_expected_call_and_fails_closed_if_it_moves() {
        let source =
            include_str!("../../../../../crates/protocol-wasm/src/component_abi/session_turn.rs");
        let replaced = replace_poll(source).unwrap();
        assert_eq!(replaced.matches(POLL_CLONE).count(), 1);
        assert_eq!(replaced.replace(POLL_CLONE, POLL), source);
        assert!(replace_poll(&replaced).is_err());
        assert!(replace_poll(&format!("{source}\n{POLL}")).is_err());
    }
}
