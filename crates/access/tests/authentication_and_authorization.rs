//! Public authentication and tenant authorization composition.

#![cfg(test)]

use std::{
    convert::Infallible,
    future::Future,
    sync::atomic::{AtomicUsize, Ordering},
};

use fleetiq_access::{
    AccessDecision, AuthorizedTenant, CallerAuthenticationError, ReadMetadata, TenantAccessPolicy,
    TenantAccessRequest, TenantAction, TenantAuthorizationService,
};
use fleetiq_domain::{ActorId, TenantId};

#[path = "../src/test_support.rs"]
mod test_support;

use test_support::{ExactGrantPolicy, authenticate};

struct CountingPolicy<'a> {
    grant: ExactGrantPolicy,
    evaluations: &'a AtomicUsize,
}

impl TenantAccessPolicy for CountingPolicy<'_> {
    type Error = Infallible;

    fn evaluate<'a>(
        &'a self,
        request: &'a TenantAccessRequest,
    ) -> impl Future<Output = Result<AccessDecision, Self::Error>> + Send + 'a {
        self.evaluations.fetch_add(1, Ordering::Relaxed);
        self.grant.evaluate(request)
    }
}

#[tokio::test]
async fn authenticated_credentials_yield_an_exact_grant_and_failures_leave_policy_untouched() {
    let actor_id = ActorId::new("actor-a").expect("valid actor ID");
    let tenant = TenantId::new("tenant-a").expect("valid tenant ID");
    let evaluations = AtomicUsize::new(0);
    let authorization = TenantAuthorizationService::new(CountingPolicy {
        grant: ExactGrantPolicy::new(actor_id, tenant.clone(), TenantAction::ReadMetadata),
        evaluations: &evaluations,
    });
    let authorize = async |credential| {
        let actor = authenticate(credential).await?;
        Ok(authorization
            .authorize::<ReadMetadata>(actor, tenant.clone())
            .await)
    };

    let grant: AuthorizedTenant<ReadMetadata> = authorize("credential-a")
        .await
        .expect("registered credential should authenticate")
        .expect("policy should grant metadata read for the exact actor and tenant");
    assert_eq!(grant.actor_id().as_str(), "actor-a");
    assert_eq!(grant.tenant_id(), &tenant);
    assert_eq!(grant.action(), TenantAction::ReadMetadata);
    assert_eq!(evaluations.load(Ordering::Relaxed), 1);

    assert!(matches!(
        authorize("credential-rejected").await,
        Err(CallerAuthenticationError::Rejected)
    ));
    assert!(matches!(
        authorize("credential-unregistered").await,
        Err(CallerAuthenticationError::Unregistered)
    ));
    assert_eq!(evaluations.load(Ordering::Relaxed), 1);
}
