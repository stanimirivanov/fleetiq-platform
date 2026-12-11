use std::{
    convert::Infallible,
    future::{Future, ready},
    sync::{Arc, Mutex},
};

use fleetiq_domain::{ActorId, AssetName, AssetTypeId, AssetTypeRef, DefinitionVersion};

use crate::{
    AccessDecision, AssetCatalogueEntry, LookaheadRow, LookaheadRows, TenantAccessPolicy,
    TenantAccessRequest, TenantAuthorizationService,
};

use super::*;

#[derive(Clone, Debug, Eq, PartialEq)]
enum RepositoryCall {
    Insert(Asset),
    FindById(TenantId, AssetId),
    ListPage(TenantId, AssetPageQuery),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TestRepositoryError;

impl fmt::Display for TestRepositoryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("test repository failed")
    }
}

impl Error for TestRepositoryError {}

#[derive(Clone, Debug)]
struct RecordingAssetRepository {
    calls: Arc<Mutex<Vec<RepositoryCall>>>,
    insert_result: Result<(), TestRepositoryError>,
    find_result: Result<Option<Asset>, TestRepositoryError>,
    page_result: Result<LookaheadRows<AssetCatalogueEntry, AssetId>, TestRepositoryError>,
}

impl Default for RecordingAssetRepository {
    fn default() -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            insert_result: Ok(()),
            find_result: Ok(None),
            page_result: Ok(LookaheadRows::in_byte_order(Vec::new())),
        }
    }
}

impl RecordingAssetRepository {
    fn returning(asset: Asset) -> Self {
        Self {
            find_result: Ok(Some(asset)),
            ..Self::default()
        }
    }

    fn failing() -> Self {
        Self {
            insert_result: Err(TestRepositoryError),
            find_result: Err(TestRepositoryError),
            page_result: Err(TestRepositoryError),
            ..Self::default()
        }
    }

    fn calls(&self) -> Vec<RepositoryCall> {
        self.calls.lock().expect("calls lock poisoned").clone()
    }
}

impl AssetRepository for RecordingAssetRepository {
    type Error = TestRepositoryError;

    fn insert<'a>(
        &'a self,
        asset: &'a Asset,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'a {
        self.calls
            .lock()
            .expect("calls lock poisoned")
            .push(RepositoryCall::Insert(asset.clone()));
        ready(self.insert_result)
    }

    fn find_by_id<'a>(
        &'a self,
        tenant_id: &'a TenantId,
        asset_id: &'a AssetId,
    ) -> impl Future<Output = Result<Option<Asset>, Self::Error>> + Send + 'a {
        self.calls
            .lock()
            .expect("calls lock poisoned")
            .push(RepositoryCall::FindById(
                tenant_id.clone(),
                asset_id.clone(),
            ));
        ready(self.find_result.clone())
    }

    fn list_entries<'a>(
        &'a self,
        tenant_id: &'a TenantId,
        query: &'a AssetPageQuery,
    ) -> impl Future<Output = Result<LookaheadRows<AssetCatalogueEntry, AssetId>, Self::Error>> + Send + 'a
    {
        self.calls
            .lock()
            .expect("calls lock poisoned")
            .push(RepositoryCall::ListPage(tenant_id.clone(), query.clone()));
        ready(self.page_result.clone())
    }
}

struct AllowAllPolicy;

impl TenantAccessPolicy for AllowAllPolicy {
    type Error = Infallible;

    fn evaluate<'a>(
        &'a self,
        _request: &'a TenantAccessRequest,
    ) -> impl Future<Output = Result<AccessDecision, Self::Error>> + Send + 'a {
        ready(Ok(AccessDecision::Allow))
    }
}

#[tokio::test]
async fn registers_asset_owned_by_the_authorized_tenant() {
    let repository = RecordingAssetRepository::default();
    let service = AssetApplicationService::new(repository.clone());
    let asset = asset("tenant-a", "asset-a");

    service
        .register(authorization::<ManageMetadata>("tenant-a").await, &asset)
        .await
        .expect("matching tenant should be registered");

    assert_eq!(repository.calls(), vec![RepositoryCall::Insert(asset)]);
}

#[tokio::test]
async fn rejects_wrong_tenant_before_persistence() {
    let repository = RecordingAssetRepository::default();
    let service = AssetApplicationService::new(repository.clone());
    let asset = asset("tenant-b", "asset-a");

    let wrong_tenant = service
        .register(authorization::<ManageMetadata>("tenant-a").await, &asset)
        .await
        .expect_err("cross-tenant asset must be rejected");
    assert!(matches!(
        wrong_tenant,
        AssetApplicationError::TenantMismatch {
            authorized_tenant_id,
            asset_tenant_id,
        } if authorized_tenant_id.as_str() == "tenant-a"
            && asset_tenant_id.as_str() == "tenant-b"
    ));
    assert_eq!(repository.calls().len(), 0);
}

#[tokio::test]
async fn lookup_derives_tenant_scope_from_read_authorization() {
    let asset = asset("tenant-a", "asset-a");
    let repository = RecordingAssetRepository::returning(asset.clone());
    let service = AssetApplicationService::new(repository.clone());
    let asset_id = asset.id().clone();

    let found = service
        .find_by_id(authorization::<ReadMetadata>("tenant-a").await, &asset_id)
        .await
        .expect("lookup should succeed");

    assert_eq!(found, Some(asset));
    assert_eq!(
        repository.calls(),
        vec![RepositoryCall::FindById(tenant_id("tenant-a"), asset_id)]
    );
}

#[tokio::test]
async fn page_derives_tenant_scope_from_read_authorization() {
    let repository = RecordingAssetRepository::default();
    let service = AssetApplicationService::new(repository.clone());
    let query = AssetPageQuery::new(25, Some(AssetId::new("asset-a").unwrap())).unwrap();

    let page = service
        .list_page(authorization::<ReadMetadata>("tenant-a").await, &query)
        .await
        .expect("catalogue read should succeed");

    assert_eq!(page.assets(), []);
    assert!(page.next_after().is_none());
    assert_eq!(
        repository.calls(),
        vec![RepositoryCall::ListPage(tenant_id("tenant-a"), query)]
    );
}

#[tokio::test]
async fn preserves_repository_failure_as_the_error_source() {
    let service = AssetApplicationService::new(RecordingAssetRepository::failing());
    let asset = asset("tenant-a", "asset-a");

    let error = service
        .register(authorization::<ManageMetadata>("tenant-a").await, &asset)
        .await
        .expect_err("repository failure should be returned");

    assert!(matches!(
        error,
        AssetApplicationError::Repository(TestRepositoryError)
    ));
    assert!(error.source().is_some());
}

async fn authorization<A: crate::TenantActionMarker>(tenant: &str) -> AuthorizedTenant<A> {
    TenantAuthorizationService::new(AllowAllPolicy)
        .authorize::<A>(
            crate::test_support::authenticated_actor(
                ActorId::new("actor-a").expect("valid actor ID"),
            )
            .await,
            tenant_id(tenant),
        )
        .await
        .expect("test policy should authorize request")
}

fn asset(tenant: &str, asset_id: &str) -> Asset {
    Asset::new(
        tenant_id(tenant),
        AssetId::new(asset_id).expect("valid asset ID"),
        AssetTypeRef::new(
            AssetTypeId::new("industrial.machine").expect("valid asset type ID"),
            DefinitionVersion::new(1).expect("valid definition version"),
        ),
        AssetName::new("Primary machine").expect("valid asset name"),
    )
}

fn tenant_id(value: &str) -> TenantId {
    TenantId::new(value).expect("valid tenant ID")
}

#[tokio::test]
async fn asset_page_uses_last_visible_row_for_continuation() {
    let entries: Vec<_> = ["asset-a", "asset-b", "asset-c"].map(asset_entry).into();
    let service = AssetApplicationService::new(RecordingAssetRepository {
        page_result: Ok(LookaheadRows::in_byte_order(entries.clone())),
        ..RecordingAssetRepository::default()
    });
    let query = AssetPageQuery::new(2, None).unwrap();

    let page = service
        .list_page(authorization::<ReadMetadata>("tenant-a").await, &query)
        .await
        .unwrap();

    assert_eq!(page.assets(), &entries[..2]);
    assert_eq!(page.next_after().map(AssetId::as_str), Some("asset-b"));
}

fn asset_entry(id: &str) -> AssetCatalogueEntry {
    let asset = asset("tenant-a", id);
    AssetCatalogueEntry::new(
        asset.tenant_id().clone(),
        asset.id().clone(),
        asset.name().clone(),
        asset.asset_type().clone(),
    )
}

#[tokio::test]
async fn asset_page_rejects_excess_and_out_of_order_rows() {
    let a = asset_entry("asset-a");
    let b = asset_entry("asset-b");
    let c = asset_entry("asset-c");
    let d = asset_entry("asset-d");
    let query = AssetPageQuery::new(2, None).unwrap();

    for (entries, expected) in [
        (
            vec![a.clone(), b.clone(), c, d],
            InvalidMetadataPage::TooManyRows {
                maximum: 3,
                actual: 4,
            },
        ),
        (vec![b, a], InvalidMetadataPage::NonAdvancingKey),
    ] {
        let service = AssetApplicationService::new(RecordingAssetRepository {
            page_result: Ok(LookaheadRows::in_byte_order(entries)),
            ..RecordingAssetRepository::default()
        });
        let result = service
            .list_page(authorization::<ReadMetadata>("tenant-a").await, &query)
            .await;
        assert!(
            matches!(result, Err(AssetApplicationError::InvalidPage(error)) if error == expected)
        );
    }
}

#[tokio::test]
async fn asset_page_preserves_the_adapter_storage_order() {
    let after = AssetId::new("asset-a").unwrap();
    let first = asset_entry("asset-A");
    let next = asset_entry("asset-ä");
    let service = AssetApplicationService::new(RecordingAssetRepository {
        page_result: Ok(LookaheadRows::in_storage_order(vec![
            LookaheadRow::new(first.clone(), Some(after.clone()), true),
            LookaheadRow::new(next, Some(first.id().clone()), true),
        ])),
        ..RecordingAssetRepository::default()
    });
    let query = AssetPageQuery::new(1, Some(after)).unwrap();

    let page = service
        .list_page(authorization::<ReadMetadata>("tenant-a").await, &query)
        .await
        .unwrap();

    assert_eq!(page.assets(), &[first]);
    assert_eq!(page.next_after().map(AssetId::as_str), Some("asset-A"));
}

#[tokio::test]
async fn asset_page_rejects_invalid_storage_order_evidence() {
    let first = asset_entry("asset-a");
    let second = asset_entry("asset-b");
    let query = AssetPageQuery::new(2, None).unwrap();

    for (rows, expected) in [
        (
            vec![LookaheadRow::new(
                first.clone(),
                Some(second.id().clone()),
                true,
            )],
            InvalidMetadataPage::PredecessorMismatch,
        ),
        (
            vec![
                LookaheadRow::new(first.clone(), None, true),
                LookaheadRow::new(second.clone(), Some(first.id().clone()), false),
            ],
            InvalidMetadataPage::NonAdvancingKey,
        ),
        (
            vec![
                LookaheadRow::new(first.clone(), None, true),
                LookaheadRow::new(second.clone(), Some(first.id().clone()), true),
                LookaheadRow::new(first.clone(), Some(second.id().clone()), true),
            ],
            InvalidMetadataPage::NonAdvancingKey,
        ),
    ] {
        let service = AssetApplicationService::new(RecordingAssetRepository {
            page_result: Ok(LookaheadRows::in_storage_order(rows)),
            ..RecordingAssetRepository::default()
        });
        let result = service
            .list_page(authorization::<ReadMetadata>("tenant-a").await, &query)
            .await;
        assert!(
            matches!(result, Err(AssetApplicationError::InvalidPage(error)) if error == expected)
        );
    }
}
