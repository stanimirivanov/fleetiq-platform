use std::{
    error::Error,
    future::{Future, ready},
    io,
};

use fleetiq_domain::{ActorId, TenantId};

use crate::{
    TenantAction, TenantDiscovery, TenantDiscoveryCandidate, TenantDiscoveryError,
    TenantDiscoveryPage, TenantDiscoveryQuery, TenantDiscoveryRepository,
    test_support::authenticate,
};

#[test]
fn query_bounds_include_both_endpoints() {
    for limit in [0, 101, u16::MAX] {
        assert!(TenantDiscoveryQuery::new(limit, None).is_err());
    }
    for limit in [1, 100] {
        assert_eq!(
            TenantDiscoveryQuery::new(limit, None).unwrap().limit(),
            limit
        );
    }
}

struct Repository;
impl TenantDiscoveryRepository for Repository {
    type Error = io::Error;
    fn find_candidates<'a>(
        &'a self,
        actor: &'a ActorId,
        query: &'a TenantDiscoveryQuery,
    ) -> impl Future<Output = Result<Vec<TenantDiscoveryCandidate>, Self::Error>> + Send + 'a {
        assert_eq!(actor.as_str(), "actor-a");
        assert_eq!(query.limit(), 1);
        assert_eq!(query.after().unwrap().as_str(), "tenant-a");
        ready(Err(io::Error::other("unavailable")))
    }
}

#[tokio::test]
async fn service_uses_authenticated_actor_and_preserves_repository_failure() {
    let actor = authenticate("credential-a").await.unwrap();
    let query = TenantDiscoveryQuery::new(1, Some(TenantId::new("tenant-a").unwrap())).unwrap();
    let error = TenantDiscovery::new(Repository)
        .find_page(actor, &query)
        .await
        .unwrap_err();
    assert!(matches!(error, TenantDiscoveryError::Repository(_)));
    let cause = error.source().unwrap().downcast_ref::<io::Error>().unwrap();
    assert_eq!(cause.kind(), io::ErrorKind::Other);
    assert_eq!(cause.to_string(), "unavailable");
}

struct InMemoryRepository(Vec<TenantDiscoveryCandidate>);

impl TenantDiscoveryRepository for InMemoryRepository {
    type Error = io::Error;

    fn find_candidates<'a>(
        &'a self,
        _: &'a ActorId,
        _: &'a TenantDiscoveryQuery,
    ) -> impl Future<Output = Result<Vec<TenantDiscoveryCandidate>, Self::Error>> + Send + 'a {
        ready(Ok(self.0.clone()))
    }
}

fn candidate(tenant_id: &str, actions: &[TenantAction]) -> TenantDiscoveryCandidate {
    TenantDiscoveryCandidate {
        tenant_id: TenantId::new(tenant_id).unwrap(),
        actions: actions.to_vec(),
    }
}

#[tokio::test]
async fn empty_page_has_no_continuation() {
    let page = discover(2, Vec::new()).await.unwrap();

    assert_eq!(page.tenants(), []);
    assert!(page.next_after().is_none());
}

#[tokio::test]
async fn page_at_the_limit_without_lookahead_has_no_continuation() {
    let page = discover(
        2,
        vec![
            candidate("tenant-a", &[TenantAction::ReadMetadata]),
            candidate("tenant-b", &[TenantAction::ReadTelemetry]),
        ],
    )
    .await
    .unwrap();

    assert_eq!(
        page.tenants()
            .iter()
            .map(|tenant| tenant.tenant_id().as_str())
            .collect::<Vec<_>>(),
        ["tenant-a", "tenant-b"]
    );
    assert!(page.next_after().is_none());
}

#[tokio::test]
async fn lookahead_yields_a_continuation_from_the_last_emitted_tenant() {
    let page = discover(
        2,
        vec![
            candidate("tenant-a", &[TenantAction::ReadMetadata]),
            candidate(
                "tenant-b",
                &[TenantAction::ManageMetadata, TenantAction::ReadMetadata],
            ),
            candidate("tenant-c", &[TenantAction::ReadTelemetry]),
        ],
    )
    .await
    .unwrap();

    assert_eq!(
        page.tenants()
            .iter()
            .map(|tenant| tenant.tenant_id().as_str())
            .collect::<Vec<_>>(),
        ["tenant-a", "tenant-b"]
    );
    assert_eq!(
        page.tenants()[1].actions(),
        [TenantAction::ManageMetadata, TenantAction::ReadMetadata]
    );
    assert_eq!(page.next_after().map(TenantId::as_str), Some("tenant-b"));
}

#[tokio::test]
async fn rejects_candidates_beyond_the_single_lookahead() {
    let result = discover(
        1,
        vec![
            candidate("tenant-a", &[TenantAction::ReadMetadata]),
            candidate("tenant-b", &[TenantAction::ReadMetadata]),
            candidate("tenant-c", &[TenantAction::ReadMetadata]),
        ],
    )
    .await;

    assert!(matches!(
        result,
        Err(TenantDiscoveryError::TooManyCandidates)
    ));
}

#[tokio::test]
async fn rejects_a_tenant_repeated_in_the_lookahead() {
    let result = discover(
        2,
        vec![
            candidate("tenant-a", &[TenantAction::ReadMetadata]),
            candidate("tenant-b", &[TenantAction::ReadMetadata]),
            candidate("tenant-b", &[TenantAction::ReadTelemetry]),
        ],
    )
    .await;

    assert!(matches!(result, Err(TenantDiscoveryError::DuplicateTenant)));
}

#[tokio::test]
async fn rejects_empty_grants_even_in_the_lookahead() {
    let result = discover(
        1,
        vec![
            candidate("tenant-a", &[TenantAction::ReadMetadata]),
            candidate("tenant-b", &[]),
        ],
    )
    .await;

    assert!(matches!(result, Err(TenantDiscoveryError::EmptyActions)));
}

#[tokio::test]
async fn rejects_a_tenant_with_repeated_grants() {
    let result = discover(
        2,
        vec![candidate(
            "tenant-a",
            &[
                TenantAction::ReadMetadata,
                TenantAction::ReadTelemetry,
                TenantAction::ReadMetadata,
            ],
        )],
    )
    .await;

    assert!(matches!(result, Err(TenantDiscoveryError::DuplicateAction)));
}

async fn discover(
    limit: u16,
    candidates: Vec<TenantDiscoveryCandidate>,
) -> Result<TenantDiscoveryPage, TenantDiscoveryError<io::Error>> {
    let actor = authenticate("credential-a").await.unwrap();
    let query = TenantDiscoveryQuery::new(limit, None).unwrap();
    TenantDiscovery::new(InMemoryRepository(candidates))
        .find_page(actor, &query)
        .await
}
