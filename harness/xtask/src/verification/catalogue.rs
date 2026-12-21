//! Authoritative commands and prerequisites for reproducible verification.
//!
//! Commands are executable argument vectors. Display text is the exact
//! contributor gate, never shell input; only the trusted base placeholder is
//! substituted by the runner. Focused groups do not replace acceptance.

use super::mutation::Target;

/// Selects an explicit gate without guessing scope from changed files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    Edit,
    Commit,
    Architecture,
    SupplyChain,
    Rust,
    RustStatic,
    RustTests,
    Coverage,
    Mutation,
    MutationIdentifier,
    MutationLiveCursor,
    MutationFrameProcessing,
    MutationSdkProcessOutput,
    MutationWasmSessionTurn,
    RustIsolation,
    WasmReleaseWorkers,
    Openapi,
    Fizzbee,
    SqlStyle,
    Acceptance,
}

impl Group {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "architecture" => Some(Self::Architecture),
            "supply-chain" => Some(Self::SupplyChain),
            "rust" => Some(Self::Rust),
            "rust-static" => Some(Self::RustStatic),
            "rust-tests" => Some(Self::RustTests),
            "coverage" => Some(Self::Coverage),
            "mutation" => Some(Self::Mutation),
            "mutation-identifier" => Some(Self::MutationIdentifier),
            "mutation-live-cursor" => Some(Self::MutationLiveCursor),
            "mutation-frame-processing" => Some(Self::MutationFrameProcessing),
            "mutation-sdk-process-output" => Some(Self::MutationSdkProcessOutput),
            "mutation-wasm-session-turn" => Some(Self::MutationWasmSessionTurn),
            "rust-isolation" => Some(Self::RustIsolation),
            "wasm-release-workers" => Some(Self::WasmReleaseWorkers),
            "openapi" => Some(Self::Openapi),
            "fizzbee" => Some(Self::Fizzbee),
            "sql-style" => Some(Self::SqlStyle),
            "acceptance" => Some(Self::Acceptance),
            _ => None,
        }
    }

    pub(crate) fn parse_stage(value: &str) -> Option<Self> {
        match value {
            "edit" => Some(Self::Edit),
            "commit" => Some(Self::Commit),
            _ => None,
        }
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Edit => "edit",
            Self::Commit => "commit",
            Self::Architecture => "architecture",
            Self::SupplyChain => "supply-chain",
            Self::Rust => "rust",
            Self::RustStatic => "rust-static",
            Self::RustTests => "rust-tests",
            Self::Coverage => "coverage",
            Self::Mutation => "mutation",
            Self::MutationIdentifier => "mutation-identifier",
            Self::MutationLiveCursor => "mutation-live-cursor",
            Self::MutationFrameProcessing => "mutation-frame-processing",
            Self::MutationSdkProcessOutput => "mutation-sdk-process-output",
            Self::MutationWasmSessionTurn => "mutation-wasm-session-turn",
            Self::RustIsolation => "rust-isolation",
            Self::WasmReleaseWorkers => "wasm-release-workers",
            Self::Openapi => "openapi",
            Self::Fizzbee => "fizzbee",
            Self::SqlStyle => "sql-style",
            Self::Acceptance => "acceptance",
        }
    }

    pub(super) const fn mutation_target(self) -> Option<Target> {
        match self {
            Self::Mutation => Some(Target::Relationship),
            Self::MutationIdentifier => Some(Target::Identifier),
            Self::MutationLiveCursor => Some(Target::LiveCursor),
            Self::MutationFrameProcessing => Some(Target::FrameProcessing),
            Self::MutationSdkProcessOutput => Some(Target::SdkProcessOutput),
            Self::MutationWasmSessionTurn => Some(Target::WasmSessionTurn),
            _ => None,
        }
    }

    /// Keeps acceptance in canonical order, including every required check.
    pub(crate) fn checks(self) -> impl Iterator<Item = &'static Check> {
        CHECKS.iter().filter(move |check| match self {
            Self::Acceptance => check.acceptance,
            Self::Edit => edit_check(check.id),
            Self::Commit => {
                edit_check(check.id)
                    || matches!(
                        check.id,
                        "architecture" | "migrations" | "secrets" | "sensor-tests"
                    )
            }
            Self::Coverage => matches!(check.id, "coverage" | "doctests"),
            Self::Rust => matches!(
                check.group,
                Self::RustStatic | Self::RustTests | Self::RustIsolation | Self::SqlStyle
            ),
            Self::RustStatic => matches!(check.group, Self::RustStatic | Self::SqlStyle),
            _ => check.group == self,
        })
    }
}

fn edit_check(id: &str) -> bool {
    matches!(id, "repository" | "executables" | "fmt" | "harness-fmt")
}

/// A condition needed to execute a check, distinct from a passing result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Prerequisite {
    TrustedBase,
    Database,
    OpenapiDependencies,
    NextestConfiguration,
    ObjectStoreFixture,
    FizzbeeHost,
    LinuxWorkers,
}

impl Prerequisite {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::ObjectStoreFixture => "object-store-fixture",
            Self::FizzbeeHost => "fizzbee-host",
            Self::LinuxWorkers => "linux-workers",
            Self::TrustedBase => "trusted-base",
            Self::Database => "database",
            Self::OpenapiDependencies => "openapi-dependencies",
            Self::NextestConfiguration => "nextest-configuration",
        }
    }

    pub(crate) const fn description(self) -> &'static str {
        match self {
            Self::ObjectStoreFixture => {
                "Local Linux Docker, GNU timeout and the pinned RustFS archive fixture; tests enforce ownership and cleanup"
            }
            Self::FizzbeeHost => "Linux x86-64 for the pinned FizzBee release",
            Self::LinuxWorkers => "Linux for the worker process_output integration suite",
            Self::TrustedBase => "An explicit trusted base resolving to an ancestor commit",
            Self::Database => {
                "DATABASE_URL for fully migrated PostgreSQL 18.6; the real gates prove schema compatibility"
            }
            Self::NextestConfiguration => {
                "Reviewed complete-suite Nextest profile and resource limits"
            }
            Self::OpenapiDependencies => {
                "Locked OpenAPI dependencies installed with pnpm install --frozen-lockfile"
            }
        }
    }
}

/// Tool identity and reviewed version policy, shared by execution and evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    Rust,
    Git,
    Gitleaks,
    Deny,
    Machete,
    Sqlx,
    Nextest,
    LlvmCov,
    Mutants,
    Node,
    Pnpm,
    Tar,
    Gzip,
    Curl,
    Python,
    PgFormatter,
}

impl Tool {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Git => "git",
            Self::Gitleaks => "gitleaks",
            Self::Deny => "cargo-deny",
            Self::Machete => "cargo-machete",
            Self::Sqlx => "sqlx",
            Self::Nextest => "cargo-nextest",
            Self::LlvmCov => "cargo-llvm-cov",
            Self::Mutants => "cargo-mutants",
            Self::Node => "node",
            Self::Pnpm => "pnpm",
            Self::Tar => "tar",
            Self::Gzip => "gzip",
            Self::Curl => "curl",
            Self::Python => "python3",
            Self::PgFormatter => "pgFormatter",
        }
    }

    /// Reviewed version or implementation requirement for each tool.
    pub(crate) const fn expected(self) -> &'static str {
        match self {
            Self::Rust => "1.100.1",
            Self::Git => "installed",
            Self::Gitleaks => crate::secrets::VERSION,
            Self::Deny => "0.20.2",
            Self::Machete | Self::LlvmCov => "0.9.2",
            Self::Mutants => "27.1.0",
            Self::Sqlx => "0.9.0",
            Self::Nextest => "0.9.145",
            Self::Node => "24",
            Self::Pnpm => "12.5.1",
            Self::Tar => "GNU tar",
            Self::Gzip => "gzip",
            Self::Curl => "installed for online downloads",
            Self::Python => "3",
            Self::PgFormatter => super::sql_style::VERSION,
        }
    }
}

/// Immutable check definition; the runner records results separately.
#[derive(Debug)]
pub(crate) struct Check {
    pub(crate) id: &'static str,
    pub(crate) group: Group,
    pub(crate) program: &'static str,
    pub(crate) args: &'static [&'static str],
    pub(crate) command: &'static str,
    pub(crate) outcome: &'static str,
    pub(crate) prerequisites: &'static [Prerequisite],
    pub(crate) tools: &'static [Tool],
    pub(crate) acceptance: bool,
}

macro_rules! mutation_check {
    (
        $group:ident, $command:literal, $outcome:literal
        $(, integration_test = $integration_test:literal)?
        $(, mutation_filter = $filter:literal)?
        $(, extra_tools = [$($extra_tool:ident),+ $(,)?])?
        $(,)?
    ) => {{
        const TARGET: Target = Group::$group
            .mutation_target()
            .expect("mutation check group has a target");
        Check {
            id: Group::$group.name(),
            group: Group::$group,
            program: "timeout",
            args: &[
                "--kill-after=5s",
                "12m",
                "cargo",
                "mutants",
                "--no-config",
                "--package",
                TARGET.package(),
                "--file",
                TARGET.file(),
                "--cargo-arg=--locked",
                "--all-features",
                "--baseline",
                "run",
                "--build-timeout",
                TARGET.build_timeout(),
                "--timeout",
                "30",
                "--jobs",
                TARGET.jobs(),
                $($filter,)?
                $(concat!("--cargo-test-arg=--test=", $integration_test),)?
            ],
            command: $command,
            outcome: $outcome,
            prerequisites: &[],
            tools: &[Tool::Rust, Tool::Git, Tool::Mutants, $($(Tool::$extra_tool,)+)?],
            acceptance: false,
        }
    }};
}

/// Application and harness acceptance checks, plus focused verification.
///
/// `@base` is an argument placeholder, never accepted as a revision itself.
/// Supplemental checks remain explicit so focused success cannot imply that
/// the database-backed acceptance gate ran.
pub(crate) static CHECKS: &[Check] = &[
    Check {
        id: "repository",
        group: Group::Architecture,
        program: "cargo",
        args: &["xtask", "repository"],
        command: "cargo xtask repository",
        outcome: "Repository documentation, review templates, and policy consistency",
        prerequisites: &[],
        tools: &[Tool::Rust],
        acceptance: true,
    },
    Check {
        id: "architecture",
        group: Group::Architecture,
        program: "cargo",
        args: &["xtask", "architecture"],
        command: "cargo xtask architecture",
        outcome: "Exact capability dependencies, external ownership, and inherited workspace lints",
        prerequisites: &[],
        tools: &[Tool::Rust],
        acceptance: true,
    },
    Check {
        id: "executables",
        group: Group::Architecture,
        program: "cargo",
        args: &["xtask", "executables", "--base", "@base"],
        command: "cargo xtask executables --base origin/main",
        outcome: "Exact registration of platform scripts, task targets, and inline CI commands",
        prerequisites: &[Prerequisite::TrustedBase],
        tools: &[Tool::Rust, Tool::Git],
        acceptance: false,
    },
    Check {
        id: "migrations",
        group: Group::Architecture,
        program: "cargo",
        args: &["xtask", "migrations", "--base", "@base"],
        command: "cargo xtask migrations --base origin/main",
        outcome: "Published SQL migration bytes and appended version inventory",
        prerequisites: &[Prerequisite::TrustedBase],
        tools: &[Tool::Rust, Tool::Git],
        acceptance: true,
    },
    Check {
        id: "secrets",
        group: Group::Architecture,
        program: "cargo",
        args: &["xtask", "secrets", "--base", "@base"],
        command: "cargo xtask secrets --base origin/main",
        outcome: "Reviewable files, raw index blobs, and trusted-base incoming history secret protection",
        prerequisites: &[Prerequisite::TrustedBase],
        tools: &[Tool::Rust, Tool::Git, Tool::Gitleaks],
        acceptance: true,
    },
    Check {
        id: "secret-fixtures",
        group: Group::Architecture,
        program: "cargo",
        args: &["xtask", "secrets", "--fixtures"],
        command: "cargo xtask secrets --fixtures",
        outcome: "Real scanner suppression, exact exception, index, and history bypass fixtures",
        prerequisites: &[],
        tools: &[Tool::Rust, Tool::Git, Tool::Gitleaks],
        acceptance: true,
    },
    Check {
        id: "deny",
        group: Group::SupplyChain,
        program: "cargo",
        args: &[
            "deny",
            "--locked",
            "check",
            "--deny",
            "index-failure",
            "--deny",
            "index-cache-load-failure",
        ],
        command: "cargo deny --locked check --deny index-failure --deny index-cache-load-failure",
        outcome: "Current advisories, licenses, sources, and dependency policy against the locked graph",
        prerequisites: &[],
        tools: &[Tool::Rust, Tool::Deny],
        acceptance: true,
    },
    Check {
        id: "machete",
        group: Group::SupplyChain,
        program: "cargo",
        args: &["machete", "--with-metadata", "--skip-target-dir"],
        command: "cargo machete --with-metadata --skip-target-dir",
        outcome: "Unused direct dependency findings using Cargo metadata",
        prerequisites: &[],
        tools: &[Tool::Rust, Tool::Machete],
        acceptance: true,
    },
    Check {
        id: "app-isolation",
        group: Group::RustIsolation,
        program: "cargo",
        args: &["xtask", "app-isolation"],
        command: "cargo xtask app-isolation",
        outcome: "Locked application build, complete suite and doctests with harness removed",
        prerequisites: &[
            Prerequisite::Database,
            Prerequisite::NextestConfiguration,
            Prerequisite::ObjectStoreFixture,
        ],
        tools: &[Tool::Rust, Tool::Git, Tool::Nextest],
        acceptance: false,
    },
    Check {
        id: "fmt",
        group: Group::RustStatic,
        program: "cargo",
        args: &["fmt", "--all", "--check"],
        command: "cargo fmt --all --check",
        outcome: "Workspace Rust formatting",
        prerequisites: &[],
        tools: &[Tool::Rust],
        acceptance: true,
    },
    Check {
        id: "sql-style",
        group: Group::SqlStyle,
        program: "cargo",
        args: &["xtask", "sql-style"],
        command: "cargo xtask sql-style",
        outcome: "Pinned PostgreSQL and Rust chain layout across tracked Rust source",
        prerequisites: &[],
        tools: &[Tool::Rust, Tool::PgFormatter],
        acceptance: true,
    },
    Check {
        id: "sqlx",
        group: Group::RustStatic,
        program: "cargo",
        args: &[
            "sqlx",
            "prepare",
            "--check",
            "--workspace",
            "--",
            "--all-targets",
            "--all-features",
        ],
        command: "cargo sqlx prepare --check --workspace -- --all-targets --all-features",
        outcome: "Committed offline query metadata against the fully migrated live schema",
        prerequisites: &[Prerequisite::Database],
        tools: &[Tool::Rust, Tool::Sqlx],
        acceptance: true,
    },
    Check {
        id: "clippy",
        group: Group::RustStatic,
        program: "cargo",
        args: &[
            "clippy",
            "--workspace",
            "--all-targets",
            "--all-features",
            "--locked",
            "--",
            "-D",
            "warnings",
        ],
        command: "cargo clippy --workspace --all-targets --all-features --locked -- -D warnings",
        outcome: "All-target, all-feature workspace lint gate with denied warnings",
        prerequisites: &[Prerequisite::Database],
        tools: &[Tool::Rust],
        acceptance: true,
    },
    Check {
        id: "tests",
        group: Group::RustTests,
        program: "cargo",
        args: &[
            "nextest",
            "run",
            "--workspace",
            "--all-features",
            "--locked",
            "--profile",
            "ci",
        ],
        command: "cargo nextest run --workspace --all-features --locked --profile ci",
        outcome: "Complete workspace behavior, bounded PostgreSQL concurrency and real immutable S3 qualification",
        prerequisites: &[
            Prerequisite::Database,
            Prerequisite::NextestConfiguration,
            Prerequisite::ObjectStoreFixture,
        ],
        tools: &[Tool::Rust, Tool::Nextest],
        acceptance: true,
    },
    Check {
        id: "wasm-release-workers",
        group: Group::WasmReleaseWorkers,
        program: "cargo",
        args: &[
            "test",
            "--release",
            "--locked",
            "--package",
            "fleetiq-protocol-wasm",
            "--test",
            "process_output",
        ],
        command: "cargo test --release --locked --package fleetiq-protocol-wasm --test process_output",
        outcome: "Release Linux workers emit valid whole responses and reject invalid responses",
        prerequisites: &[Prerequisite::LinuxWorkers],
        tools: &[Tool::Rust],
        acceptance: false,
    },
    Check {
        id: "coverage",
        group: Group::Coverage,
        program: "cargo",
        args: &[
            "llvm-cov",
            "nextest",
            "--workspace",
            "--all-features",
            "--locked",
            "--profile",
            "ci",
            "--coverage-host-only",
            "--no-rustc-wrapper",
            "--no-cfg-coverage",
            "--json",
            "--summary-only",
        ],
        command: "cargo llvm-cov nextest --workspace --all-features --locked --profile ci --coverage-host-only --no-rustc-wrapper --no-cfg-coverage --json --summary-only",
        outcome: "Advisory host application line coverage from the complete Nextest suite",
        prerequisites: &[
            Prerequisite::Database,
            Prerequisite::NextestConfiguration,
            Prerequisite::ObjectStoreFixture,
        ],
        tools: &[Tool::Rust, Tool::Nextest, Tool::LlvmCov],
        acceptance: false,
    },
    mutation_check!(
        Mutation,
        "timeout --kill-after=5s 12m cargo mutants --no-config --package fleetiq-domain --file crates/domain/src/relationship.rs --cargo-arg=--locked --all-features --baseline run --build-timeout 120 --timeout 30 --jobs 2",
        "Advisory relationship and effective interval mutation results with a passing crate baseline",
    ),
    mutation_check!(
        MutationIdentifier,
        "timeout --kill-after=5s 12m cargo mutants --no-config --package fleetiq-domain --file crates/domain/src/identifier.rs --cargo-arg=--locked --all-features --baseline run --build-timeout 120 --timeout 30 --jobs 2",
        "Advisory identifier validation mutation results with a passing crate baseline",
    ),
    mutation_check!(
        MutationLiveCursor,
        "timeout --kill-after=5s 12m cargo mutants --no-config --package fleetiq-live --file crates/live/src/revision.rs --cargo-arg=--locked --all-features --baseline run --build-timeout 120 --timeout 30 --jobs 2",
        "Advisory live revision and cursor mutation results with a passing crate baseline",
    ),
    mutation_check!(
        MutationFrameProcessing,
        "timeout --kill-after=5s 12m cargo mutants --no-config --package fleetiq-protocol-host --file crates/protocol-host/src/processing_gate.rs --cargo-arg=--locked --all-features --baseline run --build-timeout 120 --timeout 30 --jobs 2",
        "Advisory frame-output limit and rejection mutation results with a passing crate baseline",
    ),
    mutation_check!(
        MutationSdkProcessOutput,
        "timeout --kill-after=5s 12m cargo mutants --no-config --package fleetiq-protocol-sdk --file crates/protocol-sdk/src/process_output.rs --cargo-arg=--locked --all-features --baseline run --build-timeout 120 --timeout 30 --jobs 2 --cargo-test-arg=--test=process_output",
        "Advisory SDK process-output limit mutation results with a passing public integration baseline",
        integration_test = "process_output",
    ),
    mutation_check!(
        MutationWasmSessionTurn,
        "timeout --kill-after=5s 12m cargo mutants --no-config --package fleetiq-protocol-wasm --file crates/protocol-wasm/src/component_abi/session_turn.rs --cargo-arg=--locked --all-features --baseline run --build-timeout 300 --timeout 30 --jobs 1 --re=with.None$ --cargo-test-arg=--test=component_turn",
        "Advisory WASM frame consumption and failure reporting results with a passing public integration baseline",
        integration_test = "component_turn",
        mutation_filter = "--re=with.None$",
        extra_tools = [Tar],
    ),
    Check {
        id: "doctests",
        group: Group::RustTests,
        program: "cargo",
        args: &["test", "--workspace", "--all-features", "--locked", "--doc"],
        command: "cargo test --workspace --all-features --locked --doc",
        outcome: "Workspace documentation examples, including compile-fail authorization contracts",
        prerequisites: &[Prerequisite::Database],
        tools: &[Tool::Rust],
        acceptance: true,
    },
    Check {
        id: "docs",
        group: Group::RustStatic,
        program: "cargo",
        args: &["doc", "--workspace", "--no-deps", "--locked"],
        command: "cargo doc --workspace --no-deps --locked",
        outcome: "Workspace rustdoc gate with dependency documentation excluded",
        prerequisites: &[Prerequisite::Database],
        tools: &[Tool::Rust],
        acceptance: true,
    },
    Check {
        id: "harness-deny",
        group: Group::SupplyChain,
        program: "cargo",
        args: &[
            "deny",
            "--manifest-path",
            "harness/Cargo.toml",
            "--config",
            "deny.toml",
            "--locked",
            "check",
            "--deny",
            "index-failure",
            "--deny",
            "index-cache-load-failure",
        ],
        command: "cargo deny --manifest-path harness/Cargo.toml --config deny.toml --locked check --deny index-failure --deny index-cache-load-failure",
        outcome: "Check the independently locked harness for advisories, sources, and licenses",
        prerequisites: &[],
        tools: &[Tool::Rust, Tool::Deny],
        acceptance: true,
    },
    Check {
        id: "harness-machete",
        group: Group::SupplyChain,
        program: "cargo",
        args: &["machete", "--with-metadata", "--skip-target-dir", "harness"],
        command: "cargo machete --with-metadata --skip-target-dir harness",
        outcome: "Check direct harness dependencies for unused declarations",
        prerequisites: &[],
        tools: &[Tool::Rust, Tool::Machete],
        acceptance: true,
    },
    Check {
        id: "harness-fmt",
        group: Group::RustStatic,
        program: "cargo",
        args: &[
            "fmt",
            "--manifest-path",
            "harness/Cargo.toml",
            "--all",
            "--check",
        ],
        command: "cargo fmt --manifest-path harness/Cargo.toml --all --check",
        outcome: "Check harness Rust formatting",
        prerequisites: &[],
        tools: &[Tool::Rust],
        acceptance: true,
    },
    Check {
        id: "harness-clippy",
        group: Group::RustStatic,
        program: "cargo",
        args: &[
            "clippy",
            "--manifest-path",
            "harness/Cargo.toml",
            "--workspace",
            "--all-targets",
            "--all-features",
            "--locked",
            "--",
            "-D",
            "warnings",
        ],
        command: "cargo clippy --manifest-path harness/Cargo.toml --workspace --all-targets --all-features --locked -- -D warnings",
        outcome: "Check every harness target with denied warnings",
        prerequisites: &[],
        tools: &[Tool::Rust],
        acceptance: true,
    },
    Check {
        id: "harness-docs",
        group: Group::RustStatic,
        program: "cargo",
        args: &[
            "doc",
            "--manifest-path",
            "harness/Cargo.toml",
            "--workspace",
            "--no-deps",
            "--locked",
        ],
        command: "cargo doc --manifest-path harness/Cargo.toml --workspace --no-deps --locked",
        outcome: "Generate harness rustdoc",
        prerequisites: &[],
        tools: &[Tool::Rust],
        acceptance: true,
    },
    Check {
        id: "sensor-tests",
        group: Group::Architecture,
        program: "cargo",
        args: &["test", "--manifest-path", "harness/Cargo.toml", "--locked"],
        command: "cargo test --manifest-path harness/Cargo.toml --locked",
        outcome: "Repository sensor positive, negative, and bypass fixtures",
        prerequisites: &[],
        tools: &[Tool::Rust, Tool::Git, Tool::Tar],
        acceptance: true,
    },
    Check {
        id: "openapi",
        group: Group::Openapi,
        program: "pnpm",
        args: &["check:openapi"],
        command: "pnpm check:openapi",
        outcome: "Modular contract linting and byte-for-byte committed bundle consistency",
        prerequisites: &[Prerequisite::OpenapiDependencies],
        tools: &[Tool::Node, Tool::Pnpm, Tool::Git],
        acceptance: false,
    },
    Check {
        id: "fizzbee-evidence-fixtures",
        group: Group::Fizzbee,
        program: "cargo",
        args: &[
            "test",
            "--manifest-path",
            "harness/Cargo.toml",
            "--locked",
            "--bin",
            "fleetiq-xtask",
            "verification::fizzbee::",
        ],
        command: "cargo test --manifest-path harness/Cargo.toml --locked --bin fleetiq-xtask verification::fizzbee::",
        outcome: "Deterministic fixtures for checker completion and required witness evidence",
        prerequisites: &[],
        tools: &[Tool::Rust],
        acceptance: false,
    },
    Check {
        id: "fizzbee",
        group: Group::Fizzbee,
        program: "cargo",
        args: &["xtask", "fizzbee"],
        command: "cargo xtask fizzbee",
        outcome: "Bounded FizzBee safety assertions and every required reachability witness",
        prerequisites: &[Prerequisite::FizzbeeHost],
        tools: &[
            Tool::Rust,
            Tool::Git,
            Tool::Tar,
            Tool::Gzip,
            Tool::Python,
            Tool::Curl,
        ],
        acceptance: false,
    },
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{CHECKS, Group, Prerequisite, Tool};

    #[test]
    fn acceptance_preserves_the_complete_canonical_gate_in_order() {
        let commands: Vec<_> = Group::Acceptance
            .checks()
            .map(|check| check.command)
            .collect();
        assert_eq!(
            commands,
            [
                "cargo xtask repository",
                "cargo xtask architecture",
                "cargo xtask migrations --base origin/main",
                "cargo xtask secrets --base origin/main",
                "cargo xtask secrets --fixtures",
                "cargo deny --locked check --deny index-failure --deny index-cache-load-failure",
                "cargo machete --with-metadata --skip-target-dir",
                "cargo fmt --all --check",
                "cargo xtask sql-style",
                "cargo sqlx prepare --check --workspace -- --all-targets --all-features",
                "cargo clippy --workspace --all-targets --all-features --locked -- -D warnings",
                "cargo nextest run --workspace --all-features --locked --profile ci",
                "cargo test --workspace --all-features --locked --doc",
                "cargo doc --workspace --no-deps --locked",
                "cargo deny --manifest-path harness/Cargo.toml --config deny.toml --locked check --deny index-failure --deny index-cache-load-failure",
                "cargo machete --with-metadata --skip-target-dir harness",
                "cargo fmt --manifest-path harness/Cargo.toml --all --check",
                "cargo clippy --manifest-path harness/Cargo.toml --workspace --all-targets --all-features --locked -- -D warnings",
                "cargo doc --manifest-path harness/Cargo.toml --workspace --no-deps --locked",
                "cargo test --manifest-path harness/Cargo.toml --locked",
            ]
        );
    }

    #[test]
    fn inventory_ids_are_unique_and_every_explicit_group_has_checks() {
        assert_eq!(CHECKS.len(), 33);
        let ids: BTreeSet<_> = CHECKS.iter().map(|check| check.id).collect();
        assert_eq!(ids.len(), CHECKS.len());
        for group in [
            Group::Architecture,
            Group::SupplyChain,
            Group::Rust,
            Group::RustStatic,
            Group::RustTests,
            Group::Coverage,
            Group::Mutation,
            Group::MutationIdentifier,
            Group::MutationLiveCursor,
            Group::MutationFrameProcessing,
            Group::MutationSdkProcessOutput,
            Group::MutationWasmSessionTurn,
            Group::RustIsolation,
            Group::WasmReleaseWorkers,
            Group::Openapi,
            Group::Fizzbee,
            Group::SqlStyle,
        ] {
            assert!(group.checks().next().is_some());
            assert_eq!(Group::parse(group.name()), Some(group));
        }
        assert_eq!(
            Group::parse(Group::Acceptance.name()),
            Some(Group::Acceptance)
        );
        assert_eq!(Group::parse("all"), None);
        assert!(CHECKS.iter().all(|check| check.group != Group::Acceptance));
    }

    #[test]
    fn executable_arguments_match_the_canonical_display_commands() {
        for check in CHECKS {
            let arguments: Vec<_> = check
                .args
                .iter()
                .map(|value| {
                    if *value == "@base" {
                        "origin/main"
                    } else {
                        value
                    }
                })
                .collect();
            assert_eq!(
                format!("{} {}", check.program, arguments.join(" ")),
                check.command
            );
            assert_ne!(check.outcome.len(), 0);
            assert_ne!(check.tools.len(), 0);
            assert_eq!(
                check.args.contains(&"@base"),
                check.prerequisites.contains(&Prerequisite::TrustedBase),
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn wasm_mutation_display_command_passes_the_catalogue_arguments_to_the_shell() {
        let check = Group::MutationWasmSessionTurn.checks().next().unwrap();
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!(
                "timeout() {{ printf '%s\\n' \"$@\"; }}\n{}",
                check.command
            ))
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            check.args,
        );
    }

    #[test]
    fn sensor_tests_remain_required_and_isolation_and_openapi_have_focused_evidence() {
        assert!(
            Group::Architecture
                .checks()
                .any(|check| check.id == "sensor-tests" && check.tools.contains(&Tool::Tar))
        );
        assert_eq!(
            Group::Openapi
                .checks()
                .map(|check| check.id)
                .collect::<Vec<_>>(),
            ["openapi"]
        );
        assert!(
            Group::Acceptance
                .checks()
                .all(|check| check.id != "app-isolation" && check.id != "openapi")
        );
    }

    #[test]
    fn rust_inventory_matches_toolchain_and_workspace_minimum() {
        let toolchain: toml::Value =
            toml::from_str(include_str!("../../../../rust-toolchain.toml"))
                .expect("valid toolchain manifest");
        let workspace: toml::Value = toml::from_str(include_str!("../../../../Cargo.toml"))
            .expect("valid workspace manifest");
        assert_eq!(
            toolchain["toolchain"]["channel"].as_str(),
            Some(Tool::Rust.expected()),
            "upgrade the toolchain and verification inventory together"
        );
        assert_eq!(
            workspace["workspace"]["package"]["rust-version"].as_str(),
            Some(Tool::Rust.expected()),
            "the workspace minimum must match the reviewed compiler"
        );
    }

    #[test]
    fn tool_policies_keep_exact_pins_and_explicit_exceptions() {
        assert_eq!(Tool::Rust.expected(), "1.100.1");
        assert_eq!(Tool::Gitleaks.expected(), crate::secrets::VERSION);
        assert_eq!(Tool::Deny.expected(), "0.20.2");
        assert_eq!(Tool::Machete.expected(), "0.9.2");
        assert_eq!(Tool::Sqlx.expected(), "0.9.0");
        assert_eq!(Tool::Nextest.expected(), "0.9.145");
        assert_eq!(Tool::Pnpm.expected(), "12.5.1");
        assert_eq!(Tool::Node.expected(), "24");
        assert_eq!(Tool::Git.expected(), "installed");
    }
}

#[cfg(test)]
#[test]
fn rust_shards_partition_the_local_rust_group() {
    let local: std::collections::BTreeSet<_> = Group::Rust.checks().map(|check| check.id).collect();
    let mut hosted = std::collections::BTreeSet::new();
    for group in [Group::RustStatic, Group::RustTests, Group::RustIsolation] {
        assert_eq!(Group::parse(group.name()), Some(group));
        for check in group.checks() {
            assert!(
                hosted.insert(check.id),
                "{} appears in multiple shards",
                check.id
            );
        }
    }
    assert_eq!(hosted, local);
}

#[cfg(test)]
#[test]
fn edit_stage_reuses_only_the_reviewed_fast_checks() {
    assert_eq!(
        Group::Edit
            .checks()
            .map(|check| check.id)
            .collect::<Vec<_>>(),
        ["repository", "executables", "fmt", "harness-fmt"]
    );
    assert_eq!(
        Group::Edit
            .checks()
            .filter(|check| !check.prerequisites.is_empty())
            .map(|check| (check.id, check.prerequisites))
            .collect::<Vec<_>>(),
        [("executables", &[Prerequisite::TrustedBase][..])]
    );
}

#[cfg(test)]
#[test]
fn commit_stage_reuses_edit_checks_and_adds_local_pre_commit_gates() {
    let checks: Vec<_> = Group::Commit.checks().collect();
    assert_eq!(
        checks.iter().map(|check| check.id).collect::<Vec<_>>(),
        [
            "repository",
            "architecture",
            "executables",
            "migrations",
            "secrets",
            "fmt",
            "harness-fmt",
            "sensor-tests",
        ]
    );
    assert_eq!(
        checks
            .iter()
            .filter(|check| !check.prerequisites.is_empty())
            .map(|check| (check.id, check.prerequisites))
            .collect::<Vec<_>>(),
        [
            ("executables", &[Prerequisite::TrustedBase][..]),
            ("migrations", &[Prerequisite::TrustedBase][..]),
            ("secrets", &[Prerequisite::TrustedBase][..]),
        ]
    );
}
