//! Bounded metadata page contract checks through the public application services.
#![cfg(test)]

use fleetiq_access::{
    AccessDecision, AuthorizedTenant, TenantAccessPolicy, TenantAccessRequest, TenantActionMarker,
    TenantAuthorizationService,
};
use fleetiq_domain::{ActorId, TenantId};
use std::{
    convert::Infallible,
    future::{Future, ready},
};

#[path = "metadata_page_contract/asset.rs"]
mod asset;
#[path = "support/authentication.rs"]
mod authentication;
#[path = "metadata_page_contract/definition.rs"]
mod definition;
#[path = "metadata_page_contract/relationship.rs"]
mod relationship;
#[path = "metadata_page_contract/signal_binding.rs"]
mod signal_binding;

struct AllowAllPolicy;

impl TenantAccessPolicy for AllowAllPolicy {
    type Error = Infallible;

    fn evaluate<'a>(
        &'a self,
        _: &'a TenantAccessRequest,
    ) -> impl Future<Output = Result<AccessDecision, Self::Error>> + Send + 'a {
        ready(Ok(AccessDecision::Allow))
    }
}

async fn authorization<A: TenantActionMarker>(tenant: &str) -> AuthorizedTenant<A> {
    TenantAuthorizationService::new(AllowAllPolicy)
        .authorize::<A>(
            authentication::authenticated_actor(ActorId::new("actor-a").expect("valid actor ID"))
                .await,
            TenantId::new(tenant).expect("valid tenant ID"),
        )
        .await
        .expect("test policy should authorize request")
}
