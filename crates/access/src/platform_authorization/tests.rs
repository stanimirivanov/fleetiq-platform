use std::{
    convert::Infallible,
    error::Error,
    fmt,
    future::{Future, ready},
};

use fleetiq_domain::ActorId;

use crate::{
    AccessDecision, ManageIdentity, ManagePlatformAccess, ManageTenantLifecycle,
    PlatformAccessPolicy, PlatformAccessRequest, PlatformAction, PlatformActionMarker,
    PlatformAuthorizationError, PlatformAuthorizationService, ProvisionTenant,
    test_support::authenticate,
};

struct ExactPolicy {
    actor_id: ActorId,
    action: PlatformAction,
}

impl PlatformAccessPolicy for ExactPolicy {
    type Error = Infallible;

    fn evaluate<'a>(
        &'a self,
        request: &'a PlatformAccessRequest,
    ) -> impl Future<Output = Result<AccessDecision, Self::Error>> + Send + 'a {
        ready(Ok(
            if request.actor_id() == &self.actor_id && request.action() == self.action {
                AccessDecision::Allow
            } else {
                AccessDecision::Deny
            },
        ))
    }
}

struct FailingPolicy;

impl PlatformAccessPolicy for FailingPolicy {
    type Error = PolicyFailure;

    fn evaluate<'a>(
        &'a self,
        _request: &'a PlatformAccessRequest,
    ) -> impl Future<Output = Result<AccessDecision, Self::Error>> + Send + 'a {
        ready(Err(PolicyFailure))
    }
}

#[derive(Debug)]
struct PolicyFailure;

impl fmt::Display for PolicyFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("policy failure")
    }
}

impl Error for PolicyFailure {}

#[test]
fn markers_match_the_closed_platform_action_vocabulary() {
    assert_eq!(
        ManagePlatformAccess::ACTION,
        PlatformAction::ManagePlatformAccess
    );
    assert_eq!(ManageIdentity::ACTION, PlatformAction::ManageIdentity);
    assert_eq!(ProvisionTenant::ACTION, PlatformAction::ProvisionTenant);
    assert_eq!(
        ManageTenantLifecycle::ACTION,
        PlatformAction::ManageTenantLifecycle
    );
}

#[tokio::test]
async fn exact_grant_produces_matching_platform_evidence() {
    let service = PlatformAuthorizationService::new(ExactPolicy {
        actor_id: actor_id("actor-a"),
        action: PlatformAction::ProvisionTenant,
    });

    let actor = authenticate("credential-a")
        .await
        .expect("test actor should authenticate");
    let authorization = service
        .authorize::<ProvisionTenant>(actor)
        .await
        .expect("exact platform grant should authorize");

    assert_eq!(authorization.actor_id().as_str(), "actor-a");
    assert_eq!(authorization.action(), PlatformAction::ProvisionTenant);
}

#[tokio::test]
async fn grant_for_one_actor_does_not_authorize_another_actor() {
    let service = PlatformAuthorizationService::new(ExactPolicy {
        actor_id: actor_id("actor-a"),
        action: PlatformAction::ProvisionTenant,
    });

    let actor = authenticate("credential-b")
        .await
        .expect("test actor should authenticate");
    let error = service
        .authorize::<ProvisionTenant>(actor)
        .await
        .expect_err("another actor must be denied");

    assert!(matches!(error, PlatformAuthorizationError::Denied));
}

#[tokio::test]
async fn policy_failure_fails_closed() {
    let actor = authenticate("credential-a")
        .await
        .expect("test actor should authenticate");
    let error = PlatformAuthorizationService::new(FailingPolicy)
        .authorize::<ProvisionTenant>(actor)
        .await
        .expect_err("policy failure must not authorize platform access");

    assert!(matches!(error, PlatformAuthorizationError::Policy(_)));
}

fn actor_id(value: &str) -> ActorId {
    ActorId::new(value).expect("valid actor ID")
}
