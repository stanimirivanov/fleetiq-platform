use std::{fmt, path::PathBuf};

use fleetiq_domain::{ExternalIdentity, ExternalIdentitySubject, IdentityAuthorityId};

use super::{ServerConfigError, optional_environment, token_review::TokenReviewConfig};
use crate::browser_identity::BrowserIdentityConfig;

const BEARER_TOKEN: &str = "FLEETIQ_HTTP_BEARER_TOKEN";
const BEARER_AUTHORITY: &str = "FLEETIQ_HTTP_IDENTITY_AUTHORITY";
const BEARER_SUBJECT: &str = "FLEETIQ_HTTP_IDENTITY_SUBJECT";

/// The validated authentication choice for one HTTP listener.
#[derive(Clone)]
pub(crate) enum AuthenticationMode {
    Unconfigured,
    Bearer(BearerIdentityConfig),
    Browser(BrowserIdentityConfig),
    TokenReview(Box<TokenReviewConfig>),
}

impl AuthenticationMode {
    pub(super) fn from_env() -> Result<Self, ServerConfigError> {
        // Keep validation and conflict errors in their established order.
        Self::read_bearer()?.read_browser()?.read_token_review()
    }

    fn read_bearer() -> Result<Self, ServerConfigError> {
        let token = optional_environment(BEARER_TOKEN)?;
        let authority = optional_environment(BEARER_AUTHORITY)?;
        let subject = optional_environment(BEARER_SUBJECT)?;
        match (token, authority, subject) {
            (None, None, None) => Ok(Self::Unconfigured),
            (Some(token), Some(authority), Some(subject)) => {
                Self::Unconfigured.with_bearer(token, authority, subject)
            }
            _ => Err(ServerConfigError::IncompleteBearerIdentity),
        }
    }

    pub(super) fn with_bearer(
        self,
        token: impl AsRef<str>,
        authority: impl Into<String>,
        subject: impl Into<String>,
    ) -> Result<Self, ServerConfigError> {
        if !matches!(self, Self::Unconfigured | Self::Bearer(_)) {
            return Err(ServerConfigError::AmbiguousHttpIdentity);
        }
        BearerIdentityConfig::from_values(token.as_ref(), authority, subject).map(Self::Bearer)
    }

    fn read_browser(self) -> Result<Self, ServerConfigError> {
        let browser_values = [
            optional_environment("FLEETIQ_BROWSER_ORIGIN")?,
            optional_environment("FLEETIQ_OIDC_ISSUER")?,
            optional_environment("FLEETIQ_OIDC_CLIENT_ID")?,
            optional_environment("FLEETIQ_OIDC_CLIENT_SECRET")?,
            optional_environment("FLEETIQ_OIDC_IDENTITY_AUTHORITY")?,
        ];
        let mode = match browser_values {
            [None, None, None, None, None] => self,
            [
                Some(origin),
                Some(issuer),
                Some(client_id),
                Some(secret),
                Some(authority),
            ] => {
                let browser = BrowserIdentityConfig::from_values(
                    &origin, &issuer, &client_id, &secret, &authority,
                )
                .map_err(ServerConfigError::BrowserIdentity)?;
                self.with_browser(browser)?
            }
            _ => return Err(ServerConfigError::IncompleteBrowserIdentity),
        };
        let Some(path) = optional_environment("FLEETIQ_OIDC_ADDITIONAL_CA_BUNDLE")? else {
            return Ok(mode);
        };
        let Self::Browser(browser) = mode else {
            return Err(ServerConfigError::IncompleteBrowserIdentity);
        };
        browser
            .with_additional_ca_bundle(path)
            .map(Self::Browser)
            .map_err(ServerConfigError::BrowserIdentity)
    }

    pub(super) fn with_browser(
        self,
        browser: BrowserIdentityConfig,
    ) -> Result<Self, ServerConfigError> {
        if !matches!(self, Self::Unconfigured | Self::Browser(_)) {
            return Err(ServerConfigError::AmbiguousHttpIdentity);
        }
        Ok(Self::Browser(browser))
    }

    fn read_token_review(self) -> Result<Self, ServerConfigError> {
        let token_review_values = [
            optional_environment("FLEETIQ_KUBERNETES_TOKEN_REVIEW_API_ORIGIN")?,
            optional_environment("FLEETIQ_KUBERNETES_TOKEN_REVIEW_CA_BUNDLE")?,
            optional_environment("FLEETIQ_KUBERNETES_TOKEN_REVIEW_REVIEWER_TOKEN_FILE")?,
            optional_environment("FLEETIQ_KUBERNETES_TOKEN_REVIEW_IDENTITY_AUTHORITY")?,
            optional_environment("FLEETIQ_KUBERNETES_TOKEN_REVIEW_SERVICE_ACCOUNT_UID")?,
            optional_environment("FLEETIQ_KUBERNETES_TOKEN_REVIEW_AUDIENCE")?,
        ];
        match token_review_values {
            [None, None, None, None, None, None] => Ok(self),
            [
                Some(origin),
                Some(ca),
                Some(reviewer),
                Some(authority),
                Some(uid),
                Some(audience),
            ] => self.with_token_review(
                &origin,
                ca.into(),
                reviewer.into(),
                &authority,
                &uid,
                &audience,
            ),
            _ => Err(ServerConfigError::IncompleteTokenReviewIdentity),
        }
    }

    pub(super) fn with_token_review(
        self,
        origin: &str,
        ca_bundle: PathBuf,
        reviewer_token_file: PathBuf,
        authority: &str,
        service_account_uid: &str,
        audience: &str,
    ) -> Result<Self, ServerConfigError> {
        if !matches!(self, Self::Unconfigured | Self::TokenReview(_)) {
            return Err(ServerConfigError::AmbiguousHttpIdentity);
        }
        Ok(Self::TokenReview(Box::new(TokenReviewConfig::from_values(
            origin,
            ca_bundle,
            reviewer_token_file,
            authority,
            service_account_uid,
            audience,
        )?)))
    }
}

/// One configured bearer credential and the identity it establishes.
///
/// The credential is a 256-bit random value encoded as 64 hexadecimal ASCII
/// characters. This deliberately narrow adapter supports one configured
/// principal; the exact external identity must be provisioned separately.
#[derive(Clone)]
pub(crate) struct BearerIdentityConfig {
    token: [u8; 64],
    external_identity: ExternalIdentity,
}

impl BearerIdentityConfig {
    fn from_values(
        token: &str,
        authority: impl Into<String>,
        subject: impl Into<String>,
    ) -> Result<Self, ServerConfigError> {
        let token = token.as_bytes();
        let token: [u8; 64] = token
            .try_into()
            .map_err(|_| ServerConfigError::InvalidBearerToken)?;
        if !token.iter().all(u8::is_ascii_hexdigit) {
            return Err(ServerConfigError::InvalidBearerToken);
        }
        let authority = IdentityAuthorityId::new(authority)
            .map_err(|_| ServerConfigError::InvalidBearerIdentity)?;
        let subject = ExternalIdentitySubject::new(subject)
            .map_err(|_| ServerConfigError::InvalidBearerIdentity)?;
        Ok(Self {
            token,
            external_identity: ExternalIdentity::new(authority, subject),
        })
    }

    pub(crate) const fn token(&self) -> &[u8; 64] {
        &self.token
    }

    pub(crate) fn external_identity(&self) -> &ExternalIdentity {
        &self.external_identity
    }
}

impl fmt::Debug for BearerIdentityConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BearerIdentityConfig")
            .field("token", &"[REDACTED]")
            .field("external_identity", &"[REDACTED]")
            .finish()
    }
}
