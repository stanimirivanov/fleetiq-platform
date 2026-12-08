//! Public authentication and tenant authorization composition.

use std::{
    convert::Infallible,
    future::{Future, ready},
    sync::atomic::{AtomicUsize, Ordering},
};

use fleetiq_access::{
    AccessDecision, AuthorizedTenant, CallerAuthenticationError, ReadMetadata, TenantAccessPolicy,
    TenantAccessRequest, TenantAction, TenantAuthorizationService,
};
use fleetiq_domain::TenantId;

#[path = "../src/test_support.rs"]
mod test_support;

use test_support::authenticate;

struct MetadataReadPolicy<'a> {
    evaluations: &'a AtomicUsize,
}

impl TenantAccessPolicy for MetadataReadPolicy<'_> {
    type Error = Infallible;

    fn evaluate<'a>(
        &'a self,
        request: &'a TenantAccessRequest,
    ) -> impl Future<Output = Result<AccessDecision, Self::Error>> + Send + 'a {
        self.evaluations.fetch_add(1, Ordering::Relaxed);
        let decision = if request.actor_id().as_str() == "actor-a"
            && request.tenant_id().as_str() == "tenant-a"
            && request.action() == TenantAction::ReadMetadata
        {
            AccessDecision::Allow
        } else {
            AccessDecision::Deny
        };
        ready(Ok(decision))
    }
}

#[tokio::test]
async fn authenticated_credentials_yield_an_exact_grant_and_failures_leave_policy_untouched() {
    let evaluations = AtomicUsize::new(0);
    let authorization = TenantAuthorizationService::new(MetadataReadPolicy {
        evaluations: &evaluations,
    });
    let tenant = TenantId::new("tenant-a").expect("valid tenant ID");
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
