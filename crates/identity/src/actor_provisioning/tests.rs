use std::{
    convert::Infallible,
    future::ready,
    sync::{Arc, Mutex},
};

use fleetiq_domain::{ExternalIdentitySubject, IdentityAuthorityId};

use crate::{
    AccessDecision, PlatformAccessPolicy, PlatformAccessRequest, PlatformAuthorizationService,
};

use super::*;

#[derive(Clone, Default)]
struct RecordingRepository {
    commands: Arc<Mutex<Vec<ActorProvisioningCommand>>>,
}

impl ActorProvisioningRepository for RecordingRepository {
    type Error = Infallible;

    fn provision<'a>(
        &'a self,
        command: &'a ActorProvisioningCommand,
    ) -> impl Future<Output = Result<ActorProvisioningOutcome, Self::Error>> + Send + 'a {
        self.commands
            .lock()
            .expect("recording lock should remain available")
            .push(command.clone());
        ready(Ok(ActorProvisioningOutcome::Provisioned))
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
async fn derives_the_provisioner_from_manage_identity_evidence() {
    let repository = RecordingRepository::default();
    let recorded = repository.commands.clone();
    let service = ActorProvisioningService::new(repository);

    let outcome = service
        .provision(authorization::<ManageIdentity>().await, request())
        .await
        .expect("recording repository should provision");

    assert_eq!(outcome, ActorProvisioningOutcome::Provisioned);
    let commands = recorded
        .lock()
        .expect("recording lock should remain available");
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].provisioner_actor_id().as_str(), "operator-a");
    assert_eq!(commands[0].actor_id().as_str(), "actor-a");
}

async fn authorization<A: crate::PlatformActionMarker>() -> AuthorizedPlatform<A> {
    PlatformAuthorizationService::new(AllowPolicy)
        .authorize::<A>(crate::test_support::authenticated_actor(actor_id("operator-a")).await)
        .await
        .expect("test policy should authorize")
}

fn request() -> ActorProvisioningRequest {
    ActorProvisioningRequest::new(
        ActorProvisioningId::new("actor-provisioning-a").expect("valid actor provisioning ID"),
        actor_id("actor-a"),
        ExternalIdentity::new(
            IdentityAuthorityId::new("workforce-oidc").expect("valid authority ID"),
            ExternalIdentitySubject::new("subject-a").expect("valid subject"),
        ),
        UnixTimeMillis::new(1_000),
    )
}

fn actor_id(value: &str) -> ActorId {
    ActorId::new(value).expect("valid actor ID")
}
