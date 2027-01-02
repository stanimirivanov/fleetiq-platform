use std::{error::Error, ffi::OsString, fmt};

/// Selects one explicit operating mode for the `FleetIQ` process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessCommand {
    /// Run the long-lived HTTP backend.
    Serve,
    /// Serve only after read-only schema validation; never execute DDL.
    ServeChecked,
    /// Apply the embedded migrations without starting HTTP.
    Migrate,
    /// Print the embedded version/checksum inventory without configuration.
    MigrationInventory,
    /// Probe HTTP readiness on the container loopback port without database credentials.
    Healthcheck,
    /// Establish the installation's first platform operator and exit.
    BootstrapPlatformOperator,
    /// Bootstrap against an already migrated schema without DDL.
    BootstrapPlatformOperatorChecked,
    /// Run bounded durable decoding without HTTP or schema mutation.
    ReplayWorker,
    /// Interpret durable decoded observations without HTTP or schema mutation.
    SemanticWorker,
    /// Materialize bounded durable current-property batches.
    ProjectionWorker,
    /// Atomically rebuild the explicitly configured tenant projection.
    RebuildCurrent,
    /// Accept bounded registered-device TCP sessions without HTTP or DDL.
    IngestTcp,
    /// Run a plaintext loopback control session for synthetic devices only.
    BenchTcp,
    /// Subscribe to a single commissioned MQTT gateway without HTTP or DDL.
    IngestMqtt,
    /// Register one immutable first-party calculator declaration, then exit.
    RegisterCalculator,
    /// Execute one bounded first-party evaluation, then exit.
    CalculateOnce,
    /// Run explicit durable fixed-window calculator work without HTTP or DDL.
    AnalyticsWorker,
    /// Publish verified archive selections for one explicitly configured tenant.
    ArchiveWorker,
    /// Reclaim one explicitly selected and approved archive manifest.
    ReclaimOnce,
    /// Produce one explicitly selected numeric history summary.
    SummarizeOnce,
    /// Reconcile one bounded expiry batch for an explicit tenant.
    ExpireHistoryOnce,
    /// Deliver retained alerts to the configured trusted notification router.
    NotificationWorker,
    /// Print command usage without reading runtime configuration.
    Help,
}

impl ProcessCommand {
    /// Parses the process arguments after the executable name.
    ///
    /// No argument preserves the original server-start behavior. The explicit
    /// `serve` alias supports deployment manifests that prefer a named command.
    /// Bootstrap accepts no inline identity values so the external subject is
    /// not exposed through the process list.
    ///
    /// # Errors
    ///
    /// Returns [`ProcessCommandError`] for an unknown, non-Unicode, or
    /// additional argument.
    pub fn parse(
        arguments: impl IntoIterator<Item = OsString>,
    ) -> Result<Self, ProcessCommandError> {
        let mut arguments = arguments.into_iter();
        let Some(command) = arguments.next() else {
            return Ok(Self::Serve);
        };
        let command = command
            .into_string()
            .map_err(|_| ProcessCommandError::NonUnicodeArgument)?;
        let mut parsed = match command.as_str() {
            "serve" => Self::Serve,
            "migrate" => Self::Migrate,
            "calculate-once" => Self::CalculateOnce,
            "notification-worker" => Self::NotificationWorker,
            "analytics-worker" => Self::AnalyticsWorker,
            "archive-worker" => Self::ArchiveWorker,
            "reclaim-once" => Self::ReclaimOnce,
            "summarize-once" => Self::SummarizeOnce,
            "expire-history-once" => Self::ExpireHistoryOnce,
            "register-calculator" => Self::RegisterCalculator,
            "replay-worker" => Self::ReplayWorker,
            "semantic-worker" => Self::SemanticWorker,
            "project-current" => Self::ProjectionWorker,
            "rebuild-current" => Self::RebuildCurrent,
            "ingest-tcp" => Self::IngestTcp,
            "bench-tcp" => Self::BenchTcp,
            "ingest-mqtt" => Self::IngestMqtt,
            "migration-inventory" => Self::MigrationInventory,
            "healthcheck" => Self::Healthcheck,
            "bootstrap-platform-operator" => Self::BootstrapPlatformOperator,
            "help" | "--help" | "-h" => Self::Help,
            _ => return Err(ProcessCommandError::UnknownCommand),
        };
        if let Some(flag) = arguments.next() {
            if flag != "--check-schema" {
                return Err(ProcessCommandError::UnexpectedArgument);
            }
            parsed = match parsed {
                Self::Serve => Self::ServeChecked,
                Self::BootstrapPlatformOperator => Self::BootstrapPlatformOperatorChecked,
                _ => return Err(ProcessCommandError::UnexpectedArgument),
            };
        }
        if arguments.next().is_some() {
            return Err(ProcessCommandError::UnexpectedArgument);
        }
        Ok(parsed)
    }

    /// Returns bounded command usage containing no environment values.
    pub const fn usage() -> &'static str {
        "Usage: fleetiq-server [notification-worker|analytics-worker|archive-worker|reclaim-once|summarize-once|expire-history-once|calculate-once|register-calculator|serve [--check-schema]|migrate|migration-inventory|replay-worker|semantic-worker|project-current|rebuild-current|ingest-tcp|bench-tcp|ingest-mqtt|healthcheck|bootstrap-platform-operator [--check-schema]|help]\n\
         bootstrap-platform-operator requires DATABASE_URL, \
         FLEETIQ_BOOTSTRAP_ACTOR_ID, FLEETIQ_BOOTSTRAP_AUTHORITY_ID, and \
         FLEETIQ_BOOTSTRAP_EXTERNAL_SUBJECT"
    }
}

/// Invalid process command-line input.
#[derive(Debug, Eq, PartialEq)]
pub enum ProcessCommandError {
    /// An argument could not be represented as Unicode command text.
    NonUnicodeArgument,
    /// The selected command is not supported.
    UnknownCommand,
    /// The selected command does not accept another argument.
    UnexpectedArgument,
}

impl fmt::Display for ProcessCommandError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonUnicodeArgument => {
                formatter.write_str("process argument is not valid Unicode")
            }
            Self::UnknownCommand => formatter.write_str("unknown process command"),
            Self::UnexpectedArgument => formatter.write_str("unexpected process argument"),
        }
    }
}

impl Error for ProcessCommandError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_argument_and_explicit_serve_select_the_server() {
        assert_eq!(
            ProcessCommand::parse(Vec::<OsString>::new()).expect("default command should parse"),
            ProcessCommand::Serve
        );
        assert_eq!(
            ProcessCommand::parse([OsString::from("serve")]).expect("explicit serve should parse"),
            ProcessCommand::Serve
        );
    }

    #[test]
    fn bootstrap_and_help_are_explicit_modes() {
        assert_eq!(
            ProcessCommand::parse([OsString::from("bootstrap-platform-operator")])
                .expect("bootstrap command should parse"),
            ProcessCommand::BootstrapPlatformOperator
        );
        for argument in ["help", "--help", "-h"] {
            assert_eq!(
                ProcessCommand::parse([OsString::from(argument)])
                    .expect("help command should parse"),
                ProcessCommand::Help
            );
        }
    }

    #[test]
    fn production_schema_checks_are_explicit_and_reject_ambiguous_flags() {
        for (args, expected) in [
            (
                vec!["serve", "--check-schema"],
                ProcessCommand::ServeChecked,
            ),
            (
                vec!["bootstrap-platform-operator", "--check-schema"],
                ProcessCommand::BootstrapPlatformOperatorChecked,
            ),
            (
                vec!["register-calculator"],
                ProcessCommand::RegisterCalculator,
            ),
            (vec!["calculate-once"], ProcessCommand::CalculateOnce),
            (vec!["analytics-worker"], ProcessCommand::AnalyticsWorker),
            (vec!["archive-worker"], ProcessCommand::ArchiveWorker),
            (vec!["reclaim-once"], ProcessCommand::ReclaimOnce),
            (vec!["summarize-once"], ProcessCommand::SummarizeOnce),
            (
                vec!["expire-history-once"],
                ProcessCommand::ExpireHistoryOnce,
            ),
            (
                vec!["notification-worker"],
                ProcessCommand::NotificationWorker,
            ),
            (vec!["migrate"], ProcessCommand::Migrate),
            (vec!["healthcheck"], ProcessCommand::Healthcheck),
            (vec!["replay-worker"], ProcessCommand::ReplayWorker),
            (vec!["semantic-worker"], ProcessCommand::SemanticWorker),
            (vec!["project-current"], ProcessCommand::ProjectionWorker),
            (vec!["rebuild-current"], ProcessCommand::RebuildCurrent),
            (vec!["ingest-tcp"], ProcessCommand::IngestTcp),
            (vec!["bench-tcp"], ProcessCommand::BenchTcp),
            (vec!["ingest-mqtt"], ProcessCommand::IngestMqtt),
            (
                vec!["migration-inventory"],
                ProcessCommand::MigrationInventory,
            ),
        ] {
            assert_eq!(
                ProcessCommand::parse(args.into_iter().map(OsString::from)).unwrap(),
                expected
            );
        }
        for args in [
            vec!["register-calculator", "--check-schema"],
            vec!["register-calculator", "inline-json"],
            vec!["calculate-once", "inline-json"],
            vec!["analytics-worker", "--check-schema"],
            vec!["analytics-worker", "inline-json"],
            vec!["notification-worker", "--check-schema"],
            vec!["notification-worker", "inline-url"],
            vec!["calculate-once", "--check-schema"],
            vec!["reclaim-once", "--check-schema"],
            vec!["summarize-once", "--check-schema"],
            vec!["expire-history-once", "--check-schema"],
            vec!["expire-history-once", "inline-tenant"],
            vec!["reclaim-once", "inline-target"],
            vec!["migrate", "--check-schema"],
            vec!["healthcheck", "--check-schema"],
            vec!["replay-worker", "--check-schema"],
            vec!["project-current", "--check-schema"],
            vec!["rebuild-current", "--check-schema"],
            vec!["ingest-tcp", "--check-schema"],
            vec!["ingest-mqtt", "--check-schema"],
            vec!["ingest-mqtt", "inline-secret"],
            vec!["serve", "--check-schema", "--check-schema"],
            vec!["migration-inventory", "secret"],
        ] {
            assert_eq!(
                ProcessCommand::parse(args.into_iter().map(OsString::from)),
                Err(ProcessCommandError::UnexpectedArgument)
            );
        }
    }

    #[test]
    fn unknown_and_additional_arguments_are_rejected() {
        assert_eq!(
            ProcessCommand::parse([OsString::from("unknown")]),
            Err(ProcessCommandError::UnknownCommand)
        );
        assert_eq!(
            ProcessCommand::parse([
                OsString::from("bootstrap-platform-operator"),
                OsString::from("subject-must-not-be-inline"),
            ]),
            Err(ProcessCommandError::UnexpectedArgument)
        );
    }
}
