//! Repository-owned development commands for `FleetIQ`.

mod architecture;
mod cli;
mod executables;
mod migrations;
mod repository;
mod secrets;
mod verification;

use std::{env, process::ExitCode};

fn main() -> ExitCode {
    match cli::parse(env::args().skip(1)) {
        Ok(cli::Command::Architecture) => run_architecture_check(),
        #[cfg(target_os = "linux")]
        Ok(cli::Command::NightlyModels(seed)) => match verification::nightly::run(&seed) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("{message}");
                ExitCode::FAILURE
            }
        },
        Ok(cli::Command::Repository) => run_repository_check(),
        Ok(cli::Command::TcpReport(args)) => verification_result(verification::tcp::run(
            &args.directory,
            &args.plan,
            args.pin.as_deref(),
        )),
        Ok(cli::Command::MqttReport(args)) => verification_result(verification::mqtt::run(
            &args.directory,
            &args.plan,
            args.pin.as_deref(),
        )),
        Ok(cli::Command::Executables { base }) => {
            let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
            verification_result(executables::check(root, &base))
        }
        Ok(cli::Command::Migrations { base }) => run_migration_check(&base),
        Ok(cli::Command::Secrets { base }) => run_secrets_check(base.as_deref()),
        Ok(cli::Command::SecretFixtures) => run_secret_fixtures(),
        Ok(cli::Command::InstallPgFormatter) => verification_result(
            env::current_dir()
                .map_err(|error| format!("cannot read current directory: {}", error.kind()))
                .and_then(|root| verification::sql_style::install(&root)),
        ),
        Ok(cli::Command::SqlStyle) => verification_result(
            env::current_dir()
                .map_err(|error| format!("cannot read current directory: {}", error.kind()))
                .and_then(|root| verification::sql_style::check(&root)),
        ),
        Ok(cli::Command::MeasureRustCache(pairs)) => {
            verification_result(verification::rust_cache::run(&pairs))
        }
        Ok(cli::Command::VerifyPostgresRuntimeGrants) => verification_result(
            env::current_dir()
                .map_err(|error| format!("cannot read current directory: {}", error.kind()))
                .and_then(|root| verification::postgres_grants::run(&root)),
        ),
        Ok(cli::Command::MeasurePostgresFixtures) => {
            verification_result(verification::postgres_fixtures::run())
        }
        #[cfg(unix)]
        Ok(cli::Command::PilotPostgresTemplates { fail_fixture }) => {
            verification::postgres_fixtures::pilot::run(fail_fixture)
        }
        Ok(cli::Command::Fizzbee) => {
            let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
            verification_result(verification::fizzbee::run(root))
        }
        Ok(cli::Command::AppIsolation) => {
            let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
            verification_result(verification::app_isolation(root))
        }
        Ok(cli::Command::VerifyList) => verification_result(verification::list()),
        Ok(cli::Command::VerifyPrePush) => verification_result(verification::pre_push()),
        Ok(cli::Command::VerifyCi { write }) => {
            let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
            verification_result(if write {
                verification::ci::write(root)
            } else {
                verification::ci::check(root)
            })
        }
        Ok(cli::Command::Verify {
            group,
            base,
            serial,
        }) => {
            let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
            match verification::run(root, group, base.as_deref(), serial) {
                Ok(true) => ExitCode::SUCCESS,
                Ok(false) => ExitCode::FAILURE,
                Err(error) => verification_result(Err(error)),
            }
        }
        Ok(cli::Command::Help) => {
            print_usage();
            ExitCode::SUCCESS
        }
        Err(()) => {
            eprintln!("invalid xtask command or arguments");
            print_usage();
            ExitCode::FAILURE
        }
    }
}

fn run_secrets_check(base: Option<&str>) -> ExitCode {
    let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    match secrets::check(root, base) {
        Ok(report) => {
            println!(
                "secret policy passed for {} reviewable files; incoming history checked: {}",
                report.file_count(),
                report.history_checked()
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("secret policy failed:\n{error}");
            ExitCode::FAILURE
        }
    }
}

fn run_secret_fixtures() -> ExitCode {
    let root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    match secrets::verify_fixtures(root) {
        Ok(count) => {
            println!("pinned secret detector passed {count} bypass regression scenarios");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("secret detector fixtures failed:\n{error}");
            ExitCode::FAILURE
        }
    }
}

fn run_migration_check(base: &str) -> ExitCode {
    match migrations::check(base) {
        Ok(report) => {
            println!(
                "migration policy passed against {}: {} immutable migrations and {} additions",
                report.base_commit(),
                report.immutable_count(),
                report.added_count()
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("migration policy failed:\n{error}");
            ExitCode::FAILURE
        }
    }
}

fn run_repository_check() -> ExitCode {
    match repository::check() {
        Ok(report) => {
            println!(
                "repository policy passed for {} Markdown documents",
                report.document_count()
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("repository policy failed:\n{error}");
            ExitCode::FAILURE
        }
    }
}

fn run_architecture_check() -> ExitCode {
    match architecture::check() {
        Ok(report) => {
            println!(
                concat!(
                    "architecture policy passed for {} workspace packages, {} internal dependencies, ",
                    "{} external dependencies, and {} inherited lint policies"
                ),
                report.package_count(),
                report.dependency_count(),
                report.external_dependency_count(),
                report.lint_inheritance_count()
            );
            for exception in report.temporary_exceptions() {
                println!("temporary exception: {exception}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("architecture policy failed:\n{error}");
            ExitCode::FAILURE
        }
    }
}

fn print_usage() {
    eprintln!(
        "FleetIQ repository tasks\n\n\
         Usage:\n\
           cargo xtask architecture           Verify dependency ownership and inherited lints\n\
           cargo xtask nightly-models SEED   Run bounded property and PostgreSQL replay on Linux\n\
           cargo xtask tcp-report DIR PLAN_SHA256 [REVIEW_SHA256]  Validate FleetIQ TCP report on stdin\n\
           cargo xtask mqtt-report DIR PLAN_SHA256 [AUTH_SHA256]  Validate MQTT report on stdin\n\
           cargo xtask repository             Verify documentation and repository policy\n\
           cargo xtask executables --base REV  Verify executable registrations\n\
           cargo xtask migrations --base REV  Protect published migrations\n\
           cargo xtask secrets [--base REV]   Scan files, index, and optional incoming history\n\
           cargo xtask secrets --fixtures     Verify the pinned detector against bypasses\n\
           cargo xtask install-pgformatter    Install the checksum-pinned SQL formatter\n\
           cargo xtask sql-style             Check PostgreSQL formatting in the retention pilot\n\
           cargo xtask fizzbee                Check bounded models with pinned FizzBee\n\
           cargo xtask app-isolation          Build and test the application without harness/\n\
           cargo xtask measure-rust-cache RUN_ID/ATTEMPT …  Read hosted Rust CI measurements\n\
           cargo xtask verify-postgres-runtime-grants  Emit the disposable PostgreSQL 18 fixture for psql\n\
           cargo xtask measure-postgres-fixtures  Time disposable local SQLx fixtures\n\
           cargo xtask pilot-postgres-templates [--fail-fixture]  Compare private clones on Unix\n\
           cargo xtask verify --pre-push      Verify outgoing branch tips from Git hook input\n\
           cargo xtask verify --list          List commands, prerequisites, and tool pins\n\
           cargo xtask verify --stage edit --base REV  Run fast local verification\n\
           cargo xtask verify --stage commit --base REV  Run local pre-commit verification\n\
           cargo xtask verify --group GROUP [--base REV]  Run a group and record evidence\n\
           cargo xtask verify --group acceptance --base REV --serial  Run acceptance sequentially\n\
           cargo xtask verify --check-ci      Check generated CI wiring\n\
           cargo xtask verify --write-ci      Regenerate CI from reviewed template\n\n\
         Groups: architecture, supply-chain, rust, rust-static, rust-tests, rust-isolation, coverage, mutation, mutation-identifier, mutation-live-cursor, mutation-frame-processing, mutation-sdk-process-output, mutation-wasm-session-turn, wasm-release-workers, openapi, fizzbee, sql-style, acceptance"
    );
}

fn verification_result(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("verification task failed:\n{error}");
            ExitCode::FAILURE
        }
    }
}
