use std::path::PathBuf;

use fleetiq_domain::{ExternalIdentity, ExternalIdentitySubject, IdentityAuthorityId};
use url::Url;

use super::ServerConfigError;

const TOKEN_REVIEWS_PATH: &str = "/apis/authentication.k8s.io/v1/tokenreviews";
const MAX_AUDIENCE_BYTES: usize = 512;

#[derive(Clone)]
pub(crate) struct TokenReviewConfig {
    pub(crate) endpoint: Url,
    pub(crate) ca_bundle: PathBuf,
    pub(crate) reviewer_token_file: PathBuf,
    pub(crate) identity: ExternalIdentity,
    pub(crate) audience: String,
}

impl TokenReviewConfig {
    pub(super) fn from_values(
        origin: &str,
        ca_bundle: PathBuf,
        reviewer_token_file: PathBuf,
        authority: &str,
        service_account_uid: &str,
        audience: &str,
    ) -> Result<Self, ServerConfigError> {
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
}
