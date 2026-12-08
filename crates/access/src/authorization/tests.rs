use std::{
    convert::Infallible,
    error::Error,
    fmt,
    future::{Future, ready},
};

use fleetiq_domain::{ActorId, TenantId};

use crate::{
    AccessDecision, ManageMetadata, ReadMetadata, TenantAccessPolicy, TenantAccessRequest,
    TenantAction, TenantAuthorizationError, TenantAuthorizationService, test_support::authenticate,
};

struct ExactGrantPolicy {
    actor_id: ActorId,
    tenant_id: TenantId,
    action: TenantAction,
}

impl TenantAccessPolicy for ExactGrantPolicy {
    type Error = Infallible;

    fn evaluate<'a>(
        &'a self,
        request: &'a TenantAccessRequest,
    ) -> impl Future<Output = Result<AccessDecision, Self::Error>> + Send + 'a {
        let decision = if request.actor_id() == &self.actor_id
            && request.tenant_id() == &self.tenant_id
            && request.action() == self.action
        {
            AccessDecision::Allow
        } else {
            AccessDecision::Deny
        };
        ready(Ok(decision))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PolicyUnavailable;

impl fmt::Display for PolicyUnavailable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("policy unavailable")
    }
}

impl Error for PolicyUnavailable {}

struct FailingPolicy;

impl TenantAccessPolicy for FailingPolicy {
    type Error = PolicyUnavailable;

    fn evaluate<'a>(
        &'a self,
        _request: &'a TenantAccessRequest,
    ) -> impl Future<Output = Result<AccessDecision, Self::Error>> + Send + 'a {
        ready(Err(PolicyUnavailable))
    }
}

#[tokio::test]
async fn exact_policy_grant_produces_matching_authorization_evidence() {
    let service = TenantAuthorizationService::new(exact_grant(
        "actor-a",
        "tenant-a",
        TenantAction::ManageMetadata,
    ));

    let actor = authenticate("credential-a")
        .await
        .expect("test actor should authenticate");
    let authorization = service
        .authorize::<ManageMetadata>(
            actor,
            TenantId::new("tenant-a").expect("tenant ID should be valid"),
        )
        .await
        .expect("exact request should be authorized");

    assert_eq!(authorization.actor_id().as_str(), "actor-a");
    assert_eq!(authorization.tenant_id().as_str(), "tenant-a");
    assert_eq!(authorization.action(), TenantAction::ManageMetadata);
}

#[tokio::test]
async fn grant_for_one_tenant_does_not_authorize_another_tenant() {
    let service = TenantAuthorizationService::new(exact_grant(
        "actor-a",
        "tenant-a",
        TenantAction::ReadMetadata,
    ));

    let actor = authenticate("credential-a")
        .await
        .expect("test actor should authenticate");
    let error = service
        .authorize::<ReadMetadata>(
            actor,
            TenantId::new("tenant-b").expect("tenant ID should be valid"),
        )
        .await
        .expect_err("tenant selection must not imply authorization");

    assert!(matches!(error, TenantAuthorizationError::Denied));
}

#[tokio::test]
async fn grant_for_one_actor_does_not_authorize_another_actor() {
    let service = TenantAuthorizationService::new(exact_grant(
        "actor-a",
        "tenant-a",
        TenantAction::ReadMetadata,
    ));

    let actor = authenticate("credential-b")
        .await
        .expect("test actor should authenticate");
    let error = service
        .authorize::<ReadMetadata>(
            actor,
            TenantId::new("tenant-a").expect("tenant ID should be valid"),
        )
        .await
        .expect_err("one actor's grant must not authorize another actor");

    assert!(matches!(error, TenantAuthorizationError::Denied));
}

#[tokio::test]
async fn grant_for_one_action_does_not_authorize_another_action() {
    let service = TenantAuthorizationService::new(exact_grant(
        "actor-a",
        "tenant-a",
        TenantAction::ReadMetadata,
    ));

    let actor = authenticate("credential-a")
        .await
        .expect("test actor should authenticate");
    let error = service
        .authorize::<ManageMetadata>(
            actor,
            TenantId::new("tenant-a").expect("tenant ID should be valid"),
        )
        .await
        .expect_err("one action grant must not imply another");

    assert!(matches!(error, TenantAuthorizationError::Denied));
}

#[tokio::test]
async fn policy_failure_fails_closed_without_becoming_a_denial() {
    let service = TenantAuthorizationService::new(FailingPolicy);

    let actor = authenticate("credential-a")
        .await
        .expect("test actor should authenticate");
    let error = service
        .authorize::<ReadMetadata>(
            actor,
            TenantId::new("tenant-a").expect("tenant ID should be valid"),
        )
        .await
        .expect_err("policy failure must not authorize access");

    assert!(matches!(
        error,
        TenantAuthorizationError::Policy(PolicyUnavailable)
    ));
    assert!(error.source().is_some());
}

fn exact_grant(actor: &str, tenant: &str, action: TenantAction) -> ExactGrantPolicy {
    ExactGrantPolicy {
        actor_id: ActorId::new(actor).expect("actor ID should be valid"),
        tenant_id: TenantId::new(tenant).expect("tenant ID should be valid"),
        action,
    }
}
