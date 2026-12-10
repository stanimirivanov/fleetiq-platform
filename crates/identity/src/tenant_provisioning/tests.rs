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
    commands: Arc<Mutex<Vec<TenantProvisioningCommand>>>,
}

impl TenantProvisioningRepository for RecordingRepository {
    type Error = Infallible;

    fn provision<'a>(
        &'a self,
        command: &'a TenantProvisioningCommand,
    ) -> impl Future<Output = Result<TenantProvisioningOutcome, Self::Error>> + Send + 'a {
        self.commands
            .lock()
            .expect("recording lock should remain available")
            .push(command.clone());
        ready(Ok(TenantProvisioningOutcome::Provisioned))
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
async fn derives_trusted_provisioner_from_consumed_authorization() {
    let repository = RecordingRepository::default();
    let recorded = repository.commands.clone();
    let service = TenantProvisioningService::new(repository);

    let outcome = service
        .provision(
            authorization::<ProvisionTenant>("operator-a").await,
            request(),
        )
        .await
        .expect("recording repository should provision");

    assert_eq!(outcome, TenantProvisioningOutcome::Provisioned);
    let commands = recorded
        .lock()
        .expect("recording lock should remain available");
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].provisioner_actor_id().as_str(), "operator-a");
    assert_eq!(commands[0].tenant_id().as_str(), "tenant-a");
    assert_eq!(
        commands[0].initial_administrator_actor_id().as_str(),
        "admin-a"
    );
}

async fn authorization<A: crate::PlatformActionMarker>(actor: &str) -> AuthorizedPlatform<A> {
    PlatformAuthorizationService::new(AllowPolicy)
        .authorize::<A>(crate::test_support::authenticated_actor(actor_id(actor)).await)
        .await
        .expect("test policy should authorize provisioning")
}

fn request() -> TenantProvisioningRequest {
    TenantProvisioningRequest::new(
        TenantProvisioningId::new("provisioning-a").expect("valid provisioning ID"),
        TenantId::new("tenant-a").expect("valid tenant ID"),
        actor_id("admin-a"),
        UnixTimeMillis::new(1_000),
    )
}

fn actor_id(value: &str) -> ActorId {
    ActorId::new(value).expect("valid actor ID")
}
