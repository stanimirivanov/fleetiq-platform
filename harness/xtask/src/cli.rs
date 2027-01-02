//! Exact repository command shapes; rejected arguments are never echoed.

use crate::verification::Group;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ReportArgs {
    pub(super) directory: std::path::PathBuf,
    pub(super) plan: String,
    pub(super) pin: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Command {
    Architecture,
    #[cfg(target_os = "linux")]
    NightlyModels(String),
    Repository,
    ExecutionPins,
    ExecutionPreflight(ReportArgs),
    TcpReport(ReportArgs),
    MqttReport(ReportArgs),
    Executables {
        base: String,
    },
    Migrations {
        base: String,
    },
    Secrets {
        base: Option<String>,
    },
    SecretFixtures,
    AppIsolation,
    VerifyPostgresRuntimeGrants,
    MeasurePostgresFixtures,
    MeasureRustCache(Vec<crate::verification::rust_cache::Attempt>),
    #[cfg(unix)]
    PilotPostgresTemplates {
        fail_fixture: bool,
    },
    SqlStyle,
    InstallPgFormatter,
    Fizzbee,
    VerifyList,
    VerifyPrePush,
    VerifyCi {
        write: bool,
    },
    Verify {
        group: Group,
        base: Option<String>,
        serial: bool,
    },
    Help,
}

pub(super) fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Command, ()> {
    let arguments: Vec<String> = arguments.into_iter().collect();
    let fields: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match fields.as_slice() {
        [] | ["help" | "--help" | "-h"] => Ok(Command::Help),
        ["architecture"] => Ok(Command::Architecture),
        #[cfg(target_os = "linux")]
        ["nightly-models", seed] => Ok(Command::NightlyModels((*seed).to_owned())),
        ["execution-pins"] => Ok(Command::ExecutionPins),
        ["repository"] => Ok(Command::Repository),
        [
            command @ ("tcp-report" | "mqtt-report" | "execution-preflight"),
            directory,
            plan,
            pin @ ..,
        ] if pin.len() <= 1 => {
            let args = ReportArgs {
                directory: std::path::PathBuf::from(directory),
                plan: (*plan).to_owned(),
                pin: pin.first().map(|value| (*value).to_owned()),
            };
            Ok(match *command {
                "execution-preflight" => Command::ExecutionPreflight(args),
                "tcp-report" => Command::TcpReport(args),
                _ => Command::MqttReport(args),
            })
        }
        ["executables", "--base", base] if valid_base(base) => Ok(Command::Executables {
            base: (*base).to_owned(),
        }),
        ["migrations", "--base", base] if valid_base(base) => Ok(Command::Migrations {
            base: (*base).to_owned(),
        }),
        ["secrets"] => Ok(Command::Secrets { base: None }),
        ["secrets", "--base", base] if valid_base(base) => Ok(Command::Secrets {
            base: Some((*base).to_owned()),
        }),
        ["secrets", "--fixtures"] => Ok(Command::SecretFixtures),
        ["sql-style"] => Ok(Command::SqlStyle),
        ["install-pgformatter"] => Ok(Command::InstallPgFormatter),
        ["fizzbee"] => Ok(Command::Fizzbee),
        ["app-isolation"] => Ok(Command::AppIsolation),
        #[cfg(unix)]
        ["pilot-postgres-templates"] | ["pilot-postgres-templates", "--fail-fixture"] => {
            Ok(Command::PilotPostgresTemplates {
                fail_fixture: fields.len() == 2,
            })
        }
        ["measure-rust-cache", pairs @ ..] if !pairs.is_empty() => pairs
            .iter()
            .map(|pair| pair.parse())
            .collect::<Result<_, _>>()
            .map(Command::MeasureRustCache),
        ["verify-postgres-runtime-grants"] => Ok(Command::VerifyPostgresRuntimeGrants),
        ["measure-postgres-fixtures"] => Ok(Command::MeasurePostgresFixtures),
        ["verify", "--list"] => Ok(Command::VerifyList),
        ["verify", "--pre-push"] => Ok(Command::VerifyPrePush),
        ["verify", "--check-ci"] => Ok(Command::VerifyCi { write: false }),
        ["verify", "--write-ci"] => Ok(Command::VerifyCi { write: true }),
        ["verify", "--stage", stage, "--base", base] if valid_base(base) => {
            let group = Group::parse_stage(stage).ok_or(())?;
            Ok(Command::Verify {
                serial: false,
                group,
                base: Some((*base).to_owned()),
            })
        }
        [
            "verify",
            "--group",
            "acceptance",
            "--base",
            base,
            "--serial",
        ] if valid_base(base) => Ok(Command::Verify {
            group: Group::Acceptance,
            base: Some((*base).to_owned()),
            serial: true,
        }),
        ["verify", "--group", group] => Group::parse(group)
            .map(|group| Command::Verify {
                serial: false,
                group,
                base: None,
            })
            .ok_or(()),
        ["verify", "--group", group, "--base", base] if valid_base(base) => Group::parse(group)
            .filter(|group| matches!(group, Group::Architecture | Group::Acceptance))
            .map(|group| Command::Verify {
                serial: false,
                group,
                base: Some((*base).to_owned()),
            })
            .ok_or(()),
        _ => Err(()),
    }
}

fn valid_base(base: &str) -> bool {
    !base.is_empty() && !base.starts_with('-') && !base.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::{Command, Group, parse};

    fn arguments(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn accepts_only_documented_command_shapes() {
        for (input, expected) in [
            (vec![], Command::Help),
            (vec!["--help"], Command::Help),
            (vec!["architecture"], Command::Architecture),
            (vec!["repository"], Command::Repository),
            (
                vec!["migrations", "--base", "origin/main"],
                Command::Migrations {
                    base: "origin/main".to_owned(),
                },
            ),
            (vec!["secrets"], Command::Secrets { base: None }),
            (
                vec!["secrets", "--base", "base-sha"],
                Command::Secrets {
                    base: Some("base-sha".to_owned()),
                },
            ),
            (vec!["secrets", "--fixtures"], Command::SecretFixtures),
            (vec!["verify", "--list"], Command::VerifyList),
            (
                vec!["verify", "--check-ci"],
                Command::VerifyCi { write: false },
            ),
            (
                vec!["verify", "--write-ci"],
                Command::VerifyCi { write: true },
            ),
            (
                vec!["verify", "--group", "rust"],
                Command::Verify {
                    serial: false,
                    group: Group::Rust,
                    base: None,
                },
            ),
            (
                vec!["verify", "--group", "architecture", "--base", "origin/main"],
                Command::Verify {
                    serial: false,
                    group: Group::Architecture,
                    base: Some("origin/main".to_owned()),
                },
            ),
        ] {
            assert_eq!(parse(arguments(&input)), Ok(expected));
        }
    }

    #[test]
    fn serial_fallback_is_exclusive_to_acceptance() {
        let input = |group| {
            arguments(&[
                "verify",
                "--group",
                group,
                "--base",
                "origin/main",
                "--serial",
            ])
        };
        assert_eq!(
            parse(input("acceptance")),
            Ok(Command::Verify {
                group: Group::Acceptance,
                base: Some("origin/main".into()),
                serial: true
            })
        );
        assert_eq!(
            parse(arguments(&[
                "verify",
                "--group",
                "acceptance",
                "--base",
                "origin/main"
            ])),
            Ok(Command::Verify {
                group: Group::Acceptance,
                base: Some("origin/main".into()),
                serial: false
            })
        );
        assert_eq!(parse(input("architecture")), Err(()));
    }

    #[test]
    fn edit_stage_requires_an_explicit_trusted_base() {
        assert_eq!(
            parse(arguments(&[
                "verify",
                "--stage",
                "edit",
                "--base",
                "origin/main"
            ])),
            Ok(Command::Verify {
                serial: false,
                group: Group::Edit,
                base: Some("origin/main".to_owned())
            })
        );
        for input in [
            vec!["verify", "--stage", "edit"],
            vec!["verify", "--stage", "edit", "--base", "--all"],
            vec!["verify", "--stage", "edit", "--base", ""],
            vec!["verify", "--stage", "pr", "--base", "origin/main"],
            vec!["verify", "--group", "edit"],
        ] {
            assert_eq!(parse(arguments(&input)), Err(()));
        }
    }

    #[test]
    fn commit_stage_requires_an_explicit_trusted_base() {
        assert_eq!(
            parse(arguments(&[
                "verify",
                "--stage",
                "commit",
                "--base",
                "origin/main"
            ])),
            Ok(Command::Verify {
                serial: false,
                group: Group::Commit,
                base: Some("origin/main".to_owned())
            })
        );
        for input in [
            vec!["verify", "--stage", "commit"],
            vec!["verify", "--stage", "commit", "--base", "--all"],
            vec!["verify", "--group", "commit"],
        ] {
            assert_eq!(parse(arguments(&input)), Err(()));
        }
    }

    #[test]
    fn measurement_requires_explicit_positive_run_attempt_pairs() {
        let command = "measure-rust-cache";
        assert!(parse(arguments(&[command, "1/1", "99/2"])).is_ok());
        assert!(parse(arguments(&[command])).is_err());
        for argument in [
            "42", "--help", "1/0", "0/2", "1/2/3", "1/+2", "1/3?x", "1/2\n",
        ] {
            assert!(parse(arguments(&[command, "1/1", argument])).is_err());
        }
    }

    #[test]
    fn executable_guard_requires_an_explicit_base() {
        assert!(parse(arguments(&["executables", "--base", "origin/main"])).is_ok());
        assert!(parse(arguments(&["executables"])).is_err());
    }

    #[test]
    fn rejects_missing_bases_extra_arguments_and_option_injection() {
        for input in [
            vec!["migrations"],
            vec!["migrations", "--base"],
            vec!["migrations", "--base", ""],
            vec!["migrations", "--base", "--all"],
            vec!["secrets", "--base", ""],
            vec!["secrets", "--base", "HEAD\n"],
            vec!["secrets", "--fixtures", "--base", "HEAD"],
            vec!["secrets", "--baseline", "report.json"],
            vec!["app-isolation", "shards", "build", "pilot"],
            vec!["app-isolation", "shards", "run", "pilot", "1", "out"],
            vec![
                "app-isolation",
                "shards",
                "verify",
                "pilot",
                "1",
                "2",
                "baseline",
            ],
            vec!["help", "extra"],
            vec!["repository", "extra"],
            vec!["architecture", "extra"],
            vec!["verify"],
            vec!["verify", "--group", "anything"],
            vec!["verify", "--group", "rust", "--base", "--all"],
            vec!["verify", "--list", "extra"],
            vec!["verify", "--group", "rust", "--base", "origin/main"],
            vec!["verify", "--group", "rust", "--command", "echo"],
            vec!["verify", "--group", "rust", "--output", "anywhere"],
        ] {
            assert_eq!(parse(arguments(&input)), Err(()));
        }
    }
}
