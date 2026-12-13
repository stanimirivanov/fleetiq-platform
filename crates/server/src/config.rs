use std::{env, error::Error, fmt, net::SocketAddr};

use crate::{
    SchemaMode,
    browser_identity::{BrowserIdentityConfig, BrowserIdentityConfigError},
};
mod archive;
mod authentication;
pub(crate) mod token_review;
pub(crate) use authentication::{AuthenticationMode, BearerIdentityConfig};

const DEFAULT_BIND_ADDRESS: &str = "127.0.0.1:8080";

/// Validated process configuration for the `FleetIQ` backend.
///
/// The database URL may contain credentials and is therefore excluded from the
/// `Debug` representation. Configuration is immutable after startup.
#[derive(Clone)]
pub struct ServerConfig {
    database_url: String,
    schema_mode: SchemaMode,
    bind_address: SocketAddr,
    authentication: AuthenticationMode,
    archive: Option<fleetiq_archive::objects::S3ArchiveConfig>,
}

pub(crate) fn archive_from_env()
-> Result<Option<fleetiq_archive::objects::S3ArchiveConfig>, ServerConfigError> {
    archive::read([
        optional_environment("FLEETIQ_ARCHIVE_ENDPOINT")?,
        optional_environment("FLEETIQ_ARCHIVE_BUCKET")?,
        optional_environment("FLEETIQ_ARCHIVE_REGION")?,
        optional_environment("FLEETIQ_ARCHIVE_ACCESS_KEY")?,
        optional_environment("FLEETIQ_ARCHIVE_SECRET_KEY")?,
    ])
}

impl ServerConfig {
    /// Validated optional archive inputs; configuring them starts no worker or network call.
    pub const fn archive(&self) -> Option<&fleetiq_archive::objects::S3ArchiveConfig> {
        self.archive.as_ref()
    }

    /// Reads and validates backend configuration from the process environment.
    ///
    /// `DATABASE_URL` is required. `FLEETIQ_BIND_ADDRESS` defaults to
    /// `127.0.0.1:8080`, keeping an unconfigured development server local.
    /// At most one protected HTTP mode may be configured. Browser mode and
    /// `TokenReview` require HTTPS. Each mode requires its complete settings.
    ///
    /// # Errors
    ///
    /// Returns [`ServerConfigError`] when the database URL is absent or empty,
    /// an environment value is not Unicode, the bind address is invalid, or
    /// the optional HTTP identity configuration is incomplete or invalid.
    pub fn from_env() -> Result<Self, ServerConfigError> {
        let mut config = Self::from_values(
            env::var("DATABASE_URL").map_err(|error| environment_error("DATABASE_URL", &error))?,
            env::var("FLEETIQ_BIND_ADDRESS")
                .map_err(|error| environment_error("FLEETIQ_BIND_ADDRESS", &error))
                .or_else(|error| match error {
                    ServerConfigError::MissingEnvironment { .. } => {
                        Ok(DEFAULT_BIND_ADDRESS.to_owned())
                    }
                    _ => Err(error),
                })?,
        )?;
        config.authentication = AuthenticationMode::from_env()?;
        config.archive = archive_from_env()?;
        Ok(config)
    }

    /// Validates explicit configuration values.
    ///
    /// This constructor supports deterministic configuration tests and
    /// composition roots that obtain values from a source other than the
    /// process environment.
    ///
    /// # Errors
    ///
    /// Returns [`ServerConfigError`] when the database URL is empty or the bind
    /// address is not a socket address.
    pub fn from_values(
        database_url: impl Into<String>,
        bind_address: impl Into<String>,
    ) -> Result<Self, ServerConfigError> {
        let database_url = database_url.into();
        if database_url.trim().is_empty() {
            return Err(ServerConfigError::EmptyDatabaseUrl);
        }
        let bind_address_text = bind_address.into();
        let bind_address =
            bind_address_text
                .parse()
                .map_err(|source| ServerConfigError::InvalidBindAddress {
                    value: bind_address_text,
                    source,
                })?;
        Ok(Self {
            database_url,
            schema_mode: SchemaMode::Migrate,
            bind_address,
            authentication: AuthenticationMode::Unconfigured,
            archive: None,
        })
    }

    /// Enables protected metadata reads with one validated opaque credential.
    ///
    /// Replaces an existing bearer identity on this listener.
    ///
    /// # Errors
    ///
    /// Returns [`ServerConfigError::AmbiguousHttpIdentity`] if browser or
    /// Kubernetes `TokenReview` authentication is configured. Otherwise,
    /// the credential must be exactly 64 hexadecimal characters and both
    /// identity components must be valid.
    pub fn with_bearer_identity(
        mut self,
        token: impl AsRef<str>,
        authority: impl Into<String>,
        subject: impl Into<String>,
    ) -> Result<Self, ServerConfigError> {
        self.authentication = self.authentication.with_bearer(token, authority, subject)?;
        Ok(self)
    }

    /// Enables provider-neutral browser login and same-origin operator sessions.
    ///
    /// Replaces an existing browser identity on this listener.
    ///
    /// # Errors
    ///
    /// Returns [`ServerConfigError::AmbiguousHttpIdentity`] if a configured
    /// bearer credential or Kubernetes `TokenReview` is already enabled.
    pub fn with_browser_identity(
        mut self,
        browser: BrowserIdentityConfig,
    ) -> Result<Self, ServerConfigError> {
        self.authentication = self.authentication.with_browser(browser)?;
        Ok(self)
    }

    #[cfg(test)]
    pub(crate) fn with_kubernetes_token_review(
        mut self,
        origin: &str,
        ca_bundle: std::path::PathBuf,
        reviewer_token_file: std::path::PathBuf,
        authority: &str,
        service_account_uid: &str,
        audience: &str,
    ) -> Result<Self, ServerConfigError> {
        self.authentication =
            self.authentication
                .with_token_review(token_review::TokenReviewSettings {
                    origin,
                    ca_bundle,
                    reviewer_token_file,
                    authority,
                    service_account_uid,
                    audience,
                })?;
        Ok(self)
    }

    pub(crate) const fn authentication(&self) -> &AuthenticationMode {
        &self.authentication
    }

    pub(crate) fn database_url(&self) -> &str {
        &self.database_url
    }

    #[cfg(test)]
    pub(crate) const fn bearer_identity(&self) -> Option<&BearerIdentityConfig> {
        match &self.authentication {
            AuthenticationMode::Bearer(bearer) => Some(bearer),
            _ => None,
        }
    }

    /// Selects development migration or production read-only validation.
    ///
    /// Check mode requires explicit migration first and a runtime role without
    /// DDL privileges. It does not relax authentication or readiness.
    ///
    /// # Examples
    ///
    /// ```
    /// use fleetiq_server::{SchemaMode, ServerConfig};
    ///
    /// let config = ServerConfig::from_values(
    ///     "postgres://localhost/fleetiq",
    ///     "127.0.0.1:8080",
    /// )?
    /// .with_schema_mode(SchemaMode::Check);
    /// assert_eq!(config.bind_address().port(), 8080);
    /// # Ok::<(), fleetiq_server::ServerConfigError>(())
    /// ```
    #[must_use]
    pub const fn with_schema_mode(mut self, mode: SchemaMode) -> Self {
        self.schema_mode = mode;
        self
    }

    pub(crate) const fn schema_mode(&self) -> SchemaMode {
        self.schema_mode
    }

    /// Returns the validated HTTP listener address.
    pub const fn bind_address(&self) -> SocketAddr {
        self.bind_address
    }
}

impl fmt::Debug for ServerConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (bearer, browser, token_review_enabled) = match &self.authentication {
            AuthenticationMode::Unconfigured => (None, None, false),
            AuthenticationMode::Bearer(bearer) => (Some(bearer), None, false),
            AuthenticationMode::Browser(browser) => (None, Some(browser), false),
            AuthenticationMode::TokenReview(_) => (None, None, true),
        };
        formatter
            .debug_struct("ServerConfig")
            .field("database_url", &"[REDACTED]")
            .field("schema_mode", &self.schema_mode)
            .field("bind_address", &self.bind_address)
            .field("bearer_identity", &bearer)
            .field("browser_identity", &browser)
            .field("token_review_enabled", &token_review_enabled)
            .field("archive", &self.archive)
            .finish()
    }
}

/// Invalid or unavailable backend process configuration.
#[derive(Debug)]
pub enum ServerConfigError {
    /// Archive settings are incomplete or invalid; no values are echoed.
    InvalidArchive,
    /// A required environment variable is absent.
    MissingEnvironment {
        /// Required variable name.
        name: &'static str,
    },
    /// An environment variable is not valid Unicode.
    NonUnicodeEnvironment {
        /// Invalid variable name.
        name: &'static str,
    },
    /// The database connection string is empty.
    EmptyDatabaseUrl,
    /// Only some of the three bearer identity environment values were set.
    IncompleteBearerIdentity,
    /// The bearer credential is not a 256-bit hexadecimal value.
    InvalidBearerToken,
    /// The configured authority or subject violates its domain invariant.
    InvalidBearerIdentity,
    /// Some browser identity environment values are missing.
    IncompleteBrowserIdentity,
    /// Some Kubernetes `TokenReview` environment values are missing.
    IncompleteTokenReviewIdentity,
    /// Kubernetes `TokenReview` settings violate their security invariants.
    InvalidTokenReviewIdentity,
    /// More than one protected HTTP authentication mode was configured.
    AmbiguousHttpIdentity,
    /// Browser identity configuration violates its security invariants.
    BrowserIdentity(BrowserIdentityConfigError),
    /// The HTTP listener value is not a valid socket address.
    InvalidBindAddress {
        /// Rejected non-secret configuration value.
        value: String,
        /// Address parsing failure.
        source: std::net::AddrParseError,
    },
}

impl fmt::Display for ServerConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArchive=>formatter.write_str("archive configuration is incomplete or invalid"),
            Self::MissingEnvironment { name } => {
                write!(formatter, "required environment variable {name} is missing")
            }
            Self::NonUnicodeEnvironment { name } => {
                write!(
                    formatter,
                    "environment variable {name} is not valid Unicode"
                )
            }
            Self::EmptyDatabaseUrl => formatter.write_str("DATABASE_URL must not be empty"),
            Self::IncompleteBearerIdentity => formatter.write_str(
                "HTTP bearer token, identity authority, and subject must be configured together",
            ),
            Self::InvalidBearerToken => {
                formatter.write_str("HTTP bearer token must be 64 hexadecimal characters")
            }
            Self::InvalidBearerIdentity => formatter.write_str("HTTP bearer identity is invalid"),
            Self::IncompleteBrowserIdentity => formatter.write_str("browser origin, OIDC issuer, client ID, client secret, and authority must be configured together"),
            Self::IncompleteTokenReviewIdentity => formatter.write_str("Kubernetes TokenReview settings must be configured together"),
            Self::InvalidTokenReviewIdentity => formatter.write_str("Kubernetes TokenReview configuration is invalid"),
            Self::AmbiguousHttpIdentity => formatter.write_str("protected HTTP authentication modes are mutually exclusive"),
            Self::BrowserIdentity(error) => error.fmt(formatter),
            Self::InvalidBindAddress { value, .. } => {
                write!(formatter, "FLEETIQ_BIND_ADDRESS is invalid: {value}")
            }
        }
    }
}

impl Error for ServerConfigError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::InvalidBindAddress { source, .. } => Some(source),
            Self::BrowserIdentity(source) => Some(source),
            Self::InvalidArchive
            | Self::MissingEnvironment { .. }
            | Self::NonUnicodeEnvironment { .. }
            | Self::EmptyDatabaseUrl
            | Self::IncompleteBearerIdentity
            | Self::InvalidBearerToken
            | Self::InvalidBearerIdentity
            | Self::IncompleteBrowserIdentity
            | Self::IncompleteTokenReviewIdentity
            | Self::InvalidTokenReviewIdentity
            | Self::AmbiguousHttpIdentity => None,
        }
    }
}

fn environment_error(name: &'static str, error: &env::VarError) -> ServerConfigError {
    match error {
        env::VarError::NotPresent => ServerConfigError::MissingEnvironment { name },
        env::VarError::NotUnicode(_) => ServerConfigError::NonUnicodeEnvironment { name },
    }
}

fn optional_environment(name: &'static str) -> Result<Option<String>, ServerConfigError> {
    match env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(environment_error(name, &error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_values_preserve_the_listener_and_redact_the_database_url() {
        let config =
            ServerConfig::from_values("postgres://user:secret@localhost/fleetiq", "127.0.0.1:9000")
                .expect("test configuration is valid");

        assert_eq!(config.bind_address().to_string(), "127.0.0.1:9000");
        let debug = format!("{config:?}");
        assert!(debug.contains("[REDACTED]"));
        assert!(!debug.contains("secret"));
    }

    #[test]
    fn empty_database_url_and_invalid_bind_address_are_rejected() {
        assert!(matches!(
            ServerConfig::from_values(" ", DEFAULT_BIND_ADDRESS),
            Err(ServerConfigError::EmptyDatabaseUrl)
        ));
        assert!(matches!(
            ServerConfig::from_values("postgres://localhost/fleetiq", "localhost"),
            Err(ServerConfigError::InvalidBindAddress { .. })
        ));
    }

    #[test]
    fn bearer_configuration_validates_shape_and_redacts_identity() {
        let base = ServerConfig::from_values("postgres://localhost/test", "127.0.0.1:0")
            .expect("valid base configuration");
        assert!(matches!(
            base.clone()
                .with_bearer_identity("short", "workload", "reader"),
            Err(ServerConfigError::InvalidBearerToken)
        ));
        assert!(matches!(
            base.clone()
                .with_bearer_identity("a".repeat(64), " workload", "reader"),
            Err(ServerConfigError::InvalidBearerIdentity)
        ));
        let configured = base
            .with_bearer_identity("a".repeat(64), "workload", "private-subject")
            .expect("valid bearer configuration");
        let debug = format!("{configured:?}");
        assert!(!debug.contains(&"a".repeat(64)));
        assert!(!debug.contains("private-subject"));
        assert!(configured.bearer_identity().is_some());
    }

    #[test]
    fn browser_and_workload_modes_cannot_be_enabled_together() {
        let browser = BrowserIdentityConfig::from_values(
            "https://fleet.example",
            "https://identity.example",
            "client",
            "secret",
            "workforce",
        )
        .unwrap();
        let base = ServerConfig::from_values("postgres://localhost/test", "127.0.0.1:0").unwrap();
        assert!(matches!(
            base.clone()
                .with_bearer_identity("a".repeat(64), "workload", "reader")
                .unwrap()
                .with_browser_identity(browser.clone()),
            Err(ServerConfigError::AmbiguousHttpIdentity)
        ));
        assert!(matches!(
            base.with_browser_identity(browser)
                .unwrap()
                .with_bearer_identity("invalid", "workload", "reader"),
            Err(ServerConfigError::AmbiguousHttpIdentity)
        ));
    }

    #[test]
    fn public_builders_reject_replacing_token_review() {
        let config = ServerConfig::from_values("postgres://unused/test", "127.0.0.1:0")
            .unwrap()
            .with_kubernetes_token_review(
                "https://cluster.example",
                "/unused/cluster-ca.pem".into(),
                "/unused/reviewer".into(),
                "workload",
                "observer-uid",
                "fleetiq-observer",
            )
            .unwrap();
        let browser = BrowserIdentityConfig::from_values(
            "https://fleet.example",
            "https://identity.example",
            "client",
            "secret",
            "workforce",
        )
        .unwrap();

        assert!(matches!(
            config
                .clone()
                .with_bearer_identity("invalid", "workload", "reader"),
            Err(ServerConfigError::AmbiguousHttpIdentity)
        ));
        assert!(matches!(
            config.with_browser_identity(browser),
            Err(ServerConfigError::AmbiguousHttpIdentity)
        ));
    }
}
