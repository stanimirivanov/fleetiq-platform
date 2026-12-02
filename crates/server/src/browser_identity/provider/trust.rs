//! Additive OIDC trust; the protocol client and all its requests share this client.

use crate::http_trust::read_certificates;

use super::{BrowserIdentityConfig, OidcError, PROVIDER_REQUEST_TIMEOUT, reqwest};

pub(super) fn http_client(
    configuration: &BrowserIdentityConfig,
) -> Result<reqwest::Client, OidcError> {
    let mut builder = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(PROVIDER_REQUEST_TIMEOUT)
        .connect_timeout(PROVIDER_REQUEST_TIMEOUT);
    if let Some(path) = configuration.additional_ca_bundle() {
        for certificate in read_certificates(path).ok_or(OidcError::Operational)? {
            builder = builder.add_root_certificate(certificate);
        }
    }
    builder.build().map_err(|_| OidcError::Operational)
}
