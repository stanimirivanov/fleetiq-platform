use std::{
    convert::Infallible,
    future::ready,
    sync::{Arc, Mutex},
};

use fleetiq_domain::{ExternalIdentitySubject, IdentityAuthorityId};

use super::*;

#[derive(Clone, Default)]
struct RecordingRepository {
    requests: Arc<Mutex<Vec<PlatformBootstrapRequest>>>,
}

impl PlatformBootstrapRepository for RecordingRepository {
    type Error = Infallible;

    fn bootstrap<'a>(
        &'a self,
        request: &'a PlatformBootstrapRequest,
    ) -> impl Future<Output = Result<PlatformBootstrapOutcome, Self::Error>> + Send + 'a {
        self.requests
            .lock()
            .expect("recording lock should remain available")
            .push(request.clone());
        ready(Ok(PlatformBootstrapOutcome::Bootstrapped))
    }
}

#[test]
fn bootstrap_request_debug_redacts_opaque_text() {
    let request = request();
    let diagnostic = format!("{request:?}");

    assert!(!diagnostic.contains(request.external_identity().subject().as_str()));
    assert!(diagnostic.contains("<redacted>"));
}

#[tokio::test]
async fn forwards_the_complete_trusted_bootstrap_request() {
    let repository = RecordingRepository::default();
    let recorded = repository.requests.clone();
    let service = PlatformBootstrapService::new(repository);
    let request = request();

    let outcome = service
        .bootstrap(&request)
        .await
        .expect("recording repository should bootstrap");

    assert_eq!(outcome, PlatformBootstrapOutcome::Bootstrapped);
    assert_eq!(
        recorded
            .lock()
            .expect("recording lock should remain available")
            .as_slice(),
        [request]
    );
}

fn request() -> PlatformBootstrapRequest {
    PlatformBootstrapRequest::new(
        ActorId::new("operator-a").expect("valid actor ID"),
        ExternalIdentity::new(
            IdentityAuthorityId::new("workforce-oidc").expect("valid authority ID"),
            ExternalIdentitySubject::new("operator-subject").expect("valid subject"),
        ),
        UnixTimeMillis::new(1_000),
    )
}
