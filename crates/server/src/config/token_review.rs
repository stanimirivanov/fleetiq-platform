use std::path::{Path, PathBuf};

use fleetiq_domain::{ExternalIdentity, ExternalIdentitySubject, IdentityAuthorityId};
use url::Url;

use super::ServerConfigError;

const TOKEN_REVIEWS_PATH: &str = "/apis/authentication.k8s.io/v1/tokenreviews";
const MAX_AUDIENCE_BYTES: usize = 512;

pub(super) struct TokenReviewSettings<'a> {
    pub(super) origin: &'a str,
    pub(super) ca_bundle: PathBuf,
    pub(super) reviewer_token_file: PathBuf,
    pub(super) authority: &'a str,
    pub(super) service_account_uid: &'a str,
    pub(super) audience: &'a str,
}

#[derive(Clone)]
pub(crate) struct TokenReviewConfig {
    endpoint: Url,
    ca_bundle: PathBuf,
    reviewer_token_file: PathBuf,
    identity: ExternalIdentity,
    audience: String,
}

impl TokenReviewConfig {
    pub(super) fn from_settings(
        settings: TokenReviewSettings<'_>,
    ) -> Result<Self, ServerConfigError> {
        let TokenReviewSettings {
            origin,
            ca_bundle,
            reviewer_token_file,
            authority,
            service_account_uid,
            audience,
        } = settings;
        let invalid = || ServerConfigError::InvalidTokenReviewIdentity;
        let mut endpoint = Url::parse(origin).map_err(|_| invalid())?;
        if endpoint.scheme() != "https"
            || endpoint.host().is_none()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.path() != "/"
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || !ca_bundle.is_absolute()
            || !reviewer_token_file.is_absolute()
            || audience.is_empty()
            || audience.len() > MAX_AUDIENCE_BYTES
            || !audience.bytes().all(|byte| byte.is_ascii_graphic())
            || service_account_uid.is_empty()
            || !service_account_uid
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(invalid());
        }
        endpoint.set_path(TOKEN_REVIEWS_PATH);
        let authority = IdentityAuthorityId::new(authority).map_err(|_| invalid())?;
        let subject = ExternalIdentitySubject::new(service_account_uid).map_err(|_| invalid())?;
        Ok(Self {
            endpoint,
            ca_bundle,
            reviewer_token_file,
            identity: ExternalIdentity::new(authority, subject),
            audience: audience.to_owned(),
        })
    }

    pub(crate) const fn endpoint(&self) -> &Url {
        &self.endpoint
    }

    pub(crate) fn ca_bundle(&self) -> &Path {
        &self.ca_bundle
    }

    pub(crate) fn reviewer_token_file(&self) -> &Path {
        &self.reviewer_token_file
    }

    pub(crate) const fn identity(&self) -> &ExternalIdentity {
        &self.identity
    }

    pub(crate) fn audience(&self) -> &str {
        &self.audience
    }
}
