//! Direct authentication against one reviewed Kubernetes API and `ServiceAccount`.
use std::{error::Error, fmt, path::Path, sync::Arc, time::Duration};

use fleetiq_access::ExternalIdentityAuthenticator;
use fleetiq_domain::ExternalIdentity;
use reqwest::{Client, StatusCode, header};
use serde::Deserialize;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::{
    config::token_review::TokenReviewConfig,
    http_trust::{read_certificates, read_local_file},
    protected_request::HttpBearerCredential,
};

const API_VERSION: &str = "authentication.k8s.io/v1";
const REVIEW_KIND: &str = "TokenReview";
const MAX_BEARER_BYTES: usize = 8 * 1024;
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_IN_FLIGHT_REVIEWS: usize = 8;
// The status client owns a 15s refresh deadline across Job and property reads.
const REVIEW_TIMEOUT: Duration = Duration::from_secs(3);

pub(crate) struct ObserverBearer(String);

impl HttpBearerCredential for ObserverBearer {
    fn from_token(token: &str) -> Option<Self> {
        valid_bearer(token).then(|| Self(token.to_owned()))
    }
}

#[derive(Clone)]
pub(crate) struct KubernetesTokenReviewer {
    client: Client,
    config: TokenReviewConfig,
    capacity: Arc<Semaphore>,
}

impl KubernetesTokenReviewer {
    pub(crate) fn new(config: TokenReviewConfig) -> Result<Self, crate::ServerError> {
        let certificates =
            read_certificates(config.ca_bundle()).ok_or(crate::ServerError::TokenReviewStartup)?;
        let mut builder = Client::builder()
            .https_only(true)
            .tls_built_in_root_certs(false)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never());
        for certificate in certificates {
            builder = builder.add_root_certificate(certificate);
        }
        let client = builder
            .build()
            .map_err(|_| crate::ServerError::TokenReviewStartup)?;
        Ok(Self {
            client,
            config,
            capacity: Arc::new(Semaphore::new(MAX_IN_FLIGHT_REVIEWS)),
        })
    }

    async fn review(
        &self,
        credential: &ObserverBearer,
        permit: OwnedSemaphorePermit,
    ) -> Result<bool, ReviewError> {
        // Reopen the projection for kubelet's atomic rotation. The read can
        // outlive the request deadline, so it owns the slot until it returns.
        let path = self.config.reviewer_token_file().to_owned();
        let (reviewer, _permit) =
            tokio::task::spawn_blocking(move || (reviewer_token(&path), permit))
                .await
                .map_err(|_| ReviewError::ReviewerCredential)?;
        let reviewer = reviewer.ok_or(ReviewError::ReviewerCredential)?;
        let request = serde_json::json!({
            "apiVersion": API_VERSION,
            "kind": REVIEW_KIND,
            "spec": {
                "token": credential.0,
                "audiences": [self.config.audience()],
            },
        });
        let mut response = self
            .client
            .post(self.config.endpoint().clone())
            .bearer_auth(reviewer)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json")
            .body(request.to_string())
            .send()
            .await
            .map_err(|_| ReviewError::Transport)?;
        match response.status() {
            StatusCode::CREATED | StatusCode::OK => {}
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err(ReviewError::ReviewerAuthorization);
            }
            _ => return Err(ReviewError::ApiStatus),
        }

        // A TokenReview may echo its request spec and include raw diagnostic
        // text. Bound the body and never propagate payloads or parser errors.
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| ReviewError::Transport)? {
            if chunk.len() > MAX_RESPONSE_BYTES - body.len() {
                return Err(ReviewError::InvalidResponse);
            }
            body.extend_from_slice(&chunk);
        }
        let review: ReviewResponse =
            serde_json::from_slice(&body).map_err(|_| ReviewError::InvalidResponse)?;
        if review.api_version != API_VERSION || review.kind != REVIEW_KIND {
            return Err(ReviewError::InvalidResponse);
        }
        let status = review.status;
        // Kubernetes omits authenticated=false on the wire. The optional error
        // message is not a denial taxonomy and may contain private data.
        if !status.authenticated {
            return Ok(false);
        }
        if status.error.is_some_and(|error| !error.is_empty()) {
            return Err(ReviewError::InvalidResponse);
        }
        let user = status.user.ok_or(ReviewError::InvalidResponse)?;
        if user.uid.is_empty() || user.username.is_empty() {
            return Err(ReviewError::InvalidResponse);
        }
        Ok(is_service_account(&user.username)
            && user.uid == self.config.identity().subject().as_str()
            && status
                .audiences
                .iter()
                .any(|audience| audience == self.config.audience()))
    }
}

impl ExternalIdentityAuthenticator for KubernetesTokenReviewer {
    type Credential = ObserverBearer;
    type Error = ReviewError;

    async fn authenticate(
        &self,
        credential: &Self::Credential,
    ) -> Result<Option<ExternalIdentity>, Self::Error> {
        let permit = self
            .capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| ReviewError::Capacity)?;
        match tokio::time::timeout(REVIEW_TIMEOUT, self.review(credential, permit))
            .await
            .unwrap_or(Err(ReviewError::Deadline))
        {
            Ok(valid) => Ok(valid.then(|| self.config.identity().clone())),
            Err(error) => {
                eprintln!("Kubernetes TokenReview could not complete: {error}");
                Err(error)
            }
        }
    }
}

#[derive(Deserialize)]
struct ReviewResponse {
    #[serde(rename = "apiVersion")]
    api_version: String,
    kind: String,
    status: ReviewStatus,
}

#[derive(Deserialize)]
struct ReviewStatus {
    #[serde(default)]
    authenticated: bool,
    #[serde(default)]
    audiences: Vec<String>,
    user: Option<ReviewUser>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct ReviewUser {
    #[serde(default)]
    uid: String,
    #[serde(default)]
    username: String,
}

fn is_service_account(username: &str) -> bool {
    username
        .strip_prefix("system:serviceaccount:")
        .and_then(|account| account.split_once(':'))
        .is_some_and(|(namespace, name)| {
            !namespace.is_empty() && !name.is_empty() && !name.contains(':')
        })
}

fn reviewer_token(path: &Path) -> Option<String> {
    let bytes = read_local_file(path, MAX_BEARER_BYTES + 2)?;
    let value = std::str::from_utf8(&bytes).ok()?;
    let token = value.trim_end_matches(['\r', '\n']);
    valid_bearer(token).then(|| token.to_owned())
}

fn valid_bearer(token: &str) -> bool {
    if token.is_empty() || token.len() > MAX_BEARER_BYTES {
        return false;
    }
    // RFC 6750 bearer syntax. Only Kubernetes interprets the token.
    let unpadded = token.trim_end_matches('=');
    !unpadded.is_empty()
        && unpadded.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'+' | b'/')
        })
}

#[derive(Debug)]
pub(crate) enum ReviewError {
    Capacity,
    Deadline,
    ReviewerCredential,
    ReviewerAuthorization,
    Transport,
    ApiStatus,
    InvalidResponse,
}

impl fmt::Display for ReviewError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Capacity => "review capacity exhausted",
            Self::Deadline => "review deadline exceeded",
            Self::ReviewerCredential => "projected reviewer credential unavailable or invalid",
            Self::ReviewerAuthorization => "Kubernetes API denied the reviewer",
            Self::Transport => "Kubernetes API transport failed",
            Self::ApiStatus => "unexpected Kubernetes API status",
            Self::InvalidResponse => "invalid TokenReview response",
        })
    }
}

impl Error for ReviewError {}
