use std::{
    convert::Infallible,
    future::{Future, ready},
};

use fleetiq_access::{
    AccessDecision, AuthorizedTenant, ReadMetadata, TenantAccessPolicy, TenantAccessRequest,
    TenantAuthorizationService,
};
use fleetiq_domain::TenantId;

struct AllowMetadataRead;

impl TenantAccessPolicy for AllowMetadataRead {
    type Error = Infallible;

    fn evaluate<'a>(
        &'a self,
        _: &'a TenantAccessRequest,
    ) -> impl Future<Output = Result<AccessDecision, Self::Error>> + Send + 'a {
        ready(Ok(AccessDecision::Allow))
    }
}

pub(super) async fn metadata_read(tenant: &TenantId) -> AuthorizedTenant<ReadMetadata> {
    TenantAuthorizationService::new(AllowMetadataRead)
        .authorize::<ReadMetadata>(
            super::support::authenticated_actor("actor-a").await,
            tenant.clone(),
        )
        .await
        .expect("test policy authorizes metadata read")
}
