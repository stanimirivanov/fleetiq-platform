use std::{
    convert::Infallible,
    future::ready,
    sync::{Arc, Mutex},
};

use crate::{
    AccessDecision, PlatformAccessPolicy, PlatformAccessRequest, PlatformAuthorizationService,
};

use super::*;

#[derive(Clone, Default)]
struct RecordingRepository {
    changes: Arc<Mutex<Vec<PlatformAccessChange>>>,
}

impl PlatformAccessAdministrationRepository for RecordingRepository {
    type Error = Infallible;

    fn apply<'a>(
        &'a self,
        change: &'a PlatformAccessChange,
    ) -> impl Future<Output = Result<PlatformAccessChangeOutcome, Self::Error>> + Send + 'a {
        self.changes
            .lock()
            .expect("recording lock should remain available")
            .push(change.clone());
        ready(Ok(PlatformAccessChangeOutcome::Recorded(
            PlatformAccessChangeEffect::StateChanged,
        )))
    }
}

struct AllowPolicy;

impl PlatformAccessPolicy for AllowPolicy {
    type Error = Infallible;

    fn evaluate<'a>(
        &'a self,
        _request: &'a PlatformAccessRequest,
    ) -> impl Future<Output = Result<AccessDecision, Self::Error>> + Send + 'a {
        ready(Ok(AccessDecision::Allow))
    }
}

#[tokio::test]
async fn derives_the_administrator_from_authorization_evidence() {
    let repository = RecordingRepository::default();
    let recorded = repository.changes.clone();
    let outcome = PlatformAccessAdministration::new(repository)
        .apply(authorization::<ManagePlatformAccess>().await, request())
        .await
        .expect("recording repository should apply the change");

    assert_eq!(
        outcome,
        PlatformAccessChangeOutcome::Recorded(PlatformAccessChangeEffect::StateChanged)
    );
    let changes = recorded
        .lock()
        .expect("recording lock should remain available");
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].administrator_actor_id().as_str(), "operator-a");
    assert_eq!(changes[0].target_actor_id().as_str(), "operator-b");
}

async fn authorization<A: crate::PlatformActionMarker>() -> AuthorizedPlatform<A> {
    PlatformAuthorizationService::new(AllowPolicy)
        .authorize::<A>(crate::test_support::authenticated_actor(actor_id("operator-a")).await)
        .await
        .expect("test policy should authorize")
}

fn request() -> PlatformAccessChangeRequest {
    PlatformAccessChangeRequest::new(
        PlatformAccessChangeId::new("platform-change-a").expect("valid change ID"),
        actor_id("operator-b"),
        PlatformAction::ProvisionTenant,
        PlatformAccessChangeKind::Grant,
        UnixTimeMillis::new(1_000),
    )
}

fn actor_id(value: &str) -> ActorId {
    ActorId::new(value).expect("valid actor ID")
}
