//! Public authorization and persistence boundaries for tenant grants.

#![cfg(test)]

use std::{
    convert::Infallible,
    future::{Future, ready},
    sync::OnceLock,
};

use fleetiq_access::{
    AccessDecision, AuthorizedTenant, ManageAccess, TenantAccessPolicy, TenantAccessRequest,
    TenantAction, TenantAuthorizationService,
};
use fleetiq_domain::{ActorId, TenantAccessChangeId, TenantId, UnixTimeMillis};
use fleetiq_identity::{
    TenantAccessAdministration, TenantAccessAdministrationRepository, TenantAccessChange,
    TenantAccessChangeEffect, TenantAccessChangeKind, TenantAccessChangeOutcome,
    TenantAccessChangeRequest, TenantGrantCatalog, TenantGrantCatalogCursor,
    TenantGrantCatalogEntry, TenantGrantCatalogPageSize, TenantGrantCatalogQuery,
    TenantGrantCatalogRepository,
};

#[path = "../src/test_support.rs"]
mod test_support;

struct ManageAccessPolicy<'a> {
    administrator: &'a ActorId,
    tenant: &'a TenantId,
}

impl TenantAccessPolicy for ManageAccessPolicy<'_> {
    type Error = Infallible;

    fn evaluate<'a>(
        &'a self,
        request: &'a TenantAccessRequest,
    ) -> impl Future<Output = Result<AccessDecision, Self::Error>> + Send + 'a {
        let decision = if request.actor_id() == self.administrator
            && request.tenant_id() == self.tenant
            && request.action() == TenantAction::ManageAccess
        {
            AccessDecision::Allow
        } else {
            AccessDecision::Deny
        };
        ready(Ok(decision))
    }
}

async fn authorize(administrator: &ActorId, tenant: &TenantId) -> AuthorizedTenant<ManageAccess> {
    let actor = test_support::authenticated_actor(administrator.clone()).await;
    TenantAuthorizationService::new(ManageAccessPolicy {
        administrator,
        tenant,
    })
    .authorize::<ManageAccess>(actor, tenant.clone())
    .await
    .expect("administrator has the exact grant for this tenant")
}

struct RecordingChange<'a>(&'a OnceLock<TenantAccessChange>);

impl TenantAccessAdministrationRepository for RecordingChange<'_> {
    type Error = Infallible;

    fn apply<'a>(
        &'a self,
        change: &'a TenantAccessChange,
    ) -> impl Future<Output = Result<TenantAccessChangeOutcome, Self::Error>> + Send + 'a {
        self.0.set(change.clone()).expect("one change per command");
        ready(Ok(TenantAccessChangeOutcome::Recorded(
            TenantAccessChangeEffect::StateChanged,
        )))
    }
}

#[tokio::test]
async fn grants_and_revokes_are_attributed_to_the_authorized_administrator_and_tenant() {
    let administrator = ActorId::new("administrator").expect("valid administrator ID");
    let tenant = TenantId::new("authorized-tenant").expect("valid tenant ID");
    let target = ActorId::new("grant-target").expect("valid target ID");

    for (id, kind) in [
        ("grant-telemetry", TenantAccessChangeKind::Grant),
        ("revoke-telemetry", TenantAccessChangeKind::Revoke),
    ] {
        let change_id = TenantAccessChangeId::new(id).expect("valid change ID");
        let received = OnceLock::new();
        let service = TenantAccessAdministration::new(RecordingChange(&received));
        let request = TenantAccessChangeRequest::new(
            change_id.clone(),
            target.clone(),
            TenantAction::ReadTelemetry,
            kind,
            UnixTimeMillis::new(50),
        );
        assert_eq!(
            service
                .apply(authorize(&administrator, &tenant).await, request)
                .await
                .expect("command reaches the audit and grant repository"),
            TenantAccessChangeOutcome::Recorded(TenantAccessChangeEffect::StateChanged)
        );
        let change = received
            .into_inner()
            .expect("repository receives the change");
        assert_eq!(change.tenant_id(), &tenant);
        assert_eq!(change.administrator_actor_id(), &administrator);
        assert_eq!(change.target_actor_id(), &target);
        assert_eq!(change.change_id(), &change_id);
        assert_eq!(change.kind(), kind);
        assert_eq!(change.action(), TenantAction::ReadTelemetry);
        assert_eq!(change.recorded_at(), UnixTimeMillis::new(50));
    }
}

struct RecordingGrantQuery<'a>(&'a OnceLock<(TenantId, TenantGrantCatalogQuery)>);

impl TenantGrantCatalogRepository for RecordingGrantQuery<'_> {
    type Error = Infallible;

    fn find_entries<'a>(
        &'a self,
        tenant: &'a TenantId,
        query: &'a TenantGrantCatalogQuery,
    ) -> impl Future<Output = Result<Vec<TenantGrantCatalogEntry>, Self::Error>> + Send + 'a {
        self.0
            .set((tenant.clone(), query.clone()))
            .expect("one query per read");
        ready(Ok(vec![TenantGrantCatalogEntry::new(
            TenantAction::ReadTelemetry,
        )]))
    }
}

#[tokio::test]
async fn grant_catalogue_reads_the_requested_actor_in_the_authorized_tenant() {
    let administrator = ActorId::new("administrator").expect("valid administrator ID");
    let tenant = TenantId::new("authorized-tenant").expect("valid tenant ID");
    let target = ActorId::new("grant-target").expect("valid target ID");
    let received = OnceLock::new();
    let catalogue = TenantGrantCatalog::new(RecordingGrantQuery(&received));
    let query = TenantGrantCatalogQuery::new(
        target,
        TenantGrantCatalogPageSize::new(2).expect("valid page size"),
        Some(TenantGrantCatalogCursor::new(TenantAction::ReadMetadata)),
    );

    let page = catalogue
        .find_page(authorize(&administrator, &tenant).await, &query)
        .await
        .expect("the administrator can read grants");

    assert_eq!(
        received
            .into_inner()
            .expect("repository receives the query"),
        (tenant, query)
    );
    assert_eq!(
        page.entries(),
        &[TenantGrantCatalogEntry::new(TenantAction::ReadTelemetry)]
    );
    assert_eq!(page.next(), None);
}
