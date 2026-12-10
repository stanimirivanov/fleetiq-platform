use std::{
    convert::Infallible,
    error::Error,
    fmt,
    future::{Future, ready},
    sync::{Arc, Mutex},
};

use fleetiq_domain::ActorId;

use crate::{
    AccessDecision, PlatformAccessPolicy, PlatformAccessRequest, PlatformAuthorizationService,
};

use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TestRepositoryError;

impl fmt::Display for TestRepositoryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("test repository failed")
    }
}

impl Error for TestRepositoryError {}

#[derive(Clone, Debug, Default)]
struct RecordingRepository {
    calls: Arc<Mutex<usize>>,
    fail: bool,
    entries: Vec<ActorCatalogEntry>,
}

impl RecordingRepository {
    fn failing() -> Self {
        Self {
            fail: true,
            ..Self::default()
        }
    }
}

impl ActorCatalogRepository for RecordingRepository {
    type Error = TestRepositoryError;

    fn find_entries<'a>(
        &'a self,
        _query: &'a ActorCatalogQuery,
    ) -> impl Future<Output = Result<Vec<ActorCatalogEntry>, Self::Error>> + Send + 'a {
        *self.calls.lock().expect("call lock poisoned") += 1;
        ready(if self.fail {
            Err(TestRepositoryError)
        } else {
            Ok(self.entries.clone())
        })
    }
}

struct AllowAllPolicy;

impl PlatformAccessPolicy for AllowAllPolicy {
    type Error = Infallible;

    fn evaluate<'a>(
        &'a self,
        _request: &'a PlatformAccessRequest,
    ) -> impl Future<Output = Result<AccessDecision, Self::Error>> + Send + 'a {
        ready(Ok(AccessDecision::Allow))
    }
}

#[test]
fn page_size_is_bounded() {
    assert_eq!(
        ActorCatalogPageSize::new(0),
        Err(ActorCatalogPageSizeError::Zero)
    );
    assert_eq!(ActorCatalogPageSize::new(1).expect("minimum").get(), 1);
    assert_eq!(ActorCatalogPageSize::new(100).expect("maximum").get(), 100);
    assert_eq!(
        ActorCatalogPageSize::new(101),
        Err(ActorCatalogPageSizeError::TooLarge {
            maximum: 100,
            actual: 101,
        })
    );
}

#[tokio::test]
async fn identity_management_authorization_allows_one_query() {
    let repository = RecordingRepository::default();
    let page = ActorCatalog::new(repository.clone())
        .find_page(authorization::<ManageIdentity>().await, &query())
        .await
        .expect("authorized query should succeed");

    assert_eq!(page.entries().len(), 0);
    assert_eq!(page.next(), None);
    assert_eq!(*repository.calls.lock().expect("call lock poisoned"), 1);
}

#[tokio::test]
async fn exact_limit_without_a_lookahead_has_no_continuation() {
    let entries = [entry("actor-a"), entry("actor-b")];
    let repository = RecordingRepository {
        entries: entries.to_vec(),
        ..RecordingRepository::default()
    };
    let query =
        ActorCatalogQuery::new(ActorCatalogPageSize::new(2).expect("valid page size"), None);

    let page = ActorCatalog::new(repository)
        .find_page(authorization::<ManageIdentity>().await, &query)
        .await
        .expect("authorized query should succeed");

    assert_eq!(page.entries(), &entries);
    assert_eq!(page.next(), None);
}

#[tokio::test]
async fn rejects_rows_beyond_the_requested_limit_and_one_lookahead() {
    let repository = RecordingRepository {
        entries: ["actor-a", "actor-b", "actor-c", "actor-d"]
            .into_iter()
            .map(entry)
            .collect(),
        ..RecordingRepository::default()
    };
    let query =
        ActorCatalogQuery::new(ActorCatalogPageSize::new(2).expect("valid page size"), None);

    let error = ActorCatalog::new(repository)
        .find_page(authorization::<ManageIdentity>().await, &query)
        .await
        .expect_err("oversized adapter result should be rejected");

    assert!(matches!(error, ActorCatalogError::TooManyEntries));
}

#[tokio::test]
async fn preserves_repository_failure_as_the_error_source() {
    let error = ActorCatalog::new(RecordingRepository::failing())
        .find_page(authorization::<ManageIdentity>().await, &query())
        .await
        .expect_err("repository failure should be returned");

    assert!(matches!(
        error,
        ActorCatalogError::Repository(TestRepositoryError)
    ));
    assert!(error.source().is_some());
}

fn query() -> ActorCatalogQuery {
    ActorCatalogQuery::new(
        ActorCatalogPageSize::new(25).expect("valid page size"),
        None,
    )
}

fn entry(actor_id: &str) -> ActorCatalogEntry {
    ActorCatalogEntry::new(
        ActorId::new(actor_id).expect("valid actor ID"),
        ActorLifecycleState::Active,
    )
}

async fn authorization<A: crate::PlatformActionMarker>() -> AuthorizedPlatform<A> {
    PlatformAuthorizationService::new(AllowAllPolicy)
        .authorize::<A>(
            crate::test_support::authenticated_actor(
                ActorId::new("actor-admin").expect("valid actor ID"),
            )
            .await,
        )
        .await
        .expect("test policy should authorize request")
}
