mod ui_consumer;

use std::{
    convert::Infallible,
    error::Error,
    future::ready,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use fleetiq_access::{AccessDecision, ActorIdentityResolver, TenantAccessRequest, TenantAction};
use fleetiq_domain::{
    ActorId, AssetName, AssetTypeId, AssetTypeRef, DefinitionVersion, ExternalIdentifier,
    ExternalIdentifierAuthority, ExternalIdentifierKind, ExternalIdentifierValue, ExternalIdentity,
};
use fleetiq_metadata::LookaheadRows;
use tower::ServiceExt;

use crate::contract_test_support::assert_published_example;

use super::*;

const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PATH: &str = "/api/v1/tenants/tenant-a/assets/asset-1";

#[derive(Clone, Default)]
struct Calls {
    resolver: Arc<AtomicUsize>,
    policy: Arc<AtomicUsize>,
    asset: Arc<AtomicUsize>,
}

struct TestResolver {
    actor: Option<ActorId>,
    calls: Calls,
}

impl ActorIdentityResolver for TestResolver {
    type Error = Infallible;

    fn resolve<'a>(
        &'a self,
        identity: &'a ExternalIdentity,
    ) -> impl Future<Output = Result<Option<ActorId>, Self::Error>> + Send + 'a {
        assert_eq!(identity.authority_id().as_str(), "workload");
        assert_eq!(identity.subject().as_str(), "reader");
        self.calls.resolver.fetch_add(1, Ordering::SeqCst);
        ready(Ok(self.actor.clone()))
    }
}

#[derive(Clone, Copy, Debug)]
struct TestFailure;

impl std::fmt::Display for TestFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("private adapter detail")
    }
}

impl Error for TestFailure {}

struct TestPolicy {
    decision: Result<AccessDecision, TestFailure>,
    calls: Calls,
}

impl TenantAccessPolicy for TestPolicy {
    type Error = TestFailure;

    fn evaluate<'a>(
        &'a self,
        request: &'a TenantAccessRequest,
    ) -> impl Future<Output = Result<AccessDecision, Self::Error>> + Send + 'a {
        assert_eq!(request.actor_id().as_str(), "actor-a");
        assert_eq!(request.tenant_id().as_str(), "tenant-a");
        assert_eq!(request.action(), TenantAction::ReadMetadata);
        self.calls.policy.fetch_add(1, Ordering::SeqCst);
        ready(self.decision)
    }
}

struct TestAssets {
    assets: Vec<Asset>,
    calls: Calls,
}

impl AssetRepository for TestAssets {
    type Error = Infallible;

    fn insert<'a>(
        &'a self,
        _: &'a Asset,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'a {
        ready(Ok(()))
    }

    fn find_by_id<'a>(
        &'a self,
        tenant_id: &'a TenantId,
        asset_id: &'a AssetId,
    ) -> impl Future<Output = Result<Option<Asset>, Self::Error>> + Send + 'a {
        assert_eq!(tenant_id.as_str(), "tenant-a");
        assert_eq!(asset_id.as_str(), "asset-1");
        self.calls.asset.fetch_add(1, Ordering::SeqCst);
        ready(Ok(self
            .assets
            .iter()
            .find(|asset| asset.id() == asset_id)
            .cloned()))
    }

    fn list_entries<'a>(
        &'a self,
        tenant_id: &'a TenantId,
        query: &'a AssetPageQuery,
    ) -> impl Future<Output = Result<LookaheadRows<AssetCatalogueEntry, AssetId>, Self::Error>> + Send + 'a
    {
        assert_eq!(tenant_id.as_str(), "tenant-a");
        self.calls.asset.fetch_add(1, Ordering::SeqCst);
        let assets = self
            .assets
            .iter()
            .filter(|asset| query.after().is_none_or(|after| asset.id() > after))
            .take(usize::from(query.limit()) + 1)
            .map(|asset| {
                AssetCatalogueEntry::new(
                    asset.tenant_id().clone(),
                    asset.id().clone(),
                    asset.name().clone(),
                    asset.asset_type().clone(),
                )
            })
            .collect();
        ready(Ok(LookaheadRows::in_byte_order(assets)))
    }
}

fn sample_asset() -> Asset {
    sample_asset_with_id("asset-1")
}

fn sample_asset_with_id(id: &str) -> Asset {
    let mut asset = Asset::new(
        TenantId::new("tenant-a").unwrap(),
        AssetId::new(id).unwrap(),
        AssetTypeRef::new(
            AssetTypeId::new("generic.machine").unwrap(),
            DefinitionVersion::new(1).unwrap(),
        ),
        AssetName::new("Primary machine").unwrap(),
    );
    asset
        .add_external_identifier(ExternalIdentifier::new(
            ExternalIdentifierKind::new("manufacturer.serial-number").unwrap(),
            Some(ExternalIdentifierAuthority::new("maker-a").unwrap()),
            ExternalIdentifierValue::new("SN-100").unwrap(),
        ))
        .unwrap();
    asset
}

fn router(
    actor: Option<ActorId>,
    decision: Result<AccessDecision, TestFailure>,
    asset: Option<Asset>,
    calls: Calls,
) -> Router {
    router_with_assets(actor, decision, asset.into_iter().collect(), calls)
}

fn router_with_assets(
    actor: Option<ActorId>,
    decision: Result<AccessDecision, TestFailure>,
    assets: Vec<Asset>,
    calls: Calls,
) -> Router {
    let bearer = crate::ServerConfig::from_values("postgres://localhost/test", "127.0.0.1:0")
        .unwrap()
        .with_bearer_identity(TOKEN, "workload", "reader")
        .unwrap()
        .bearer_identity()
        .unwrap()
        .clone();
    asset_router(
        CallerAuthenticationService::new(
            ConfiguredBearerAuthenticator::new(bearer),
            TestResolver {
                actor,
                calls: calls.clone(),
            },
        ),
        TenantAuthorizationService::new(TestPolicy {
            decision,
            calls: calls.clone(),
        }),
        AssetApplicationService::new(TestAssets { assets, calls }),
    )
}

fn request(path: &str, token: Option<&str>) -> Request<Body> {
    let mut builder = Request::get(path);
    if let Some(token) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    builder.body(Body::empty()).unwrap()
}

fn actor() -> ActorId {
    ActorId::new("actor-a").unwrap()
}

#[tokio::test]
async fn missing_or_invalid_credentials_never_reach_identity_resolution() {
    let calls = Calls::default();
    let router = router(
        Some(actor()),
        Ok(AccessDecision::Allow),
        Some(sample_asset()),
        calls.clone(),
    );
    for candidate in [None, Some("b".repeat(64))] {
        let response = router
            .clone()
            .oneshot(request(PATH, candidate.as_deref()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            response.headers()[header::WWW_AUTHENTICATE],
            "Bearer realm=\"FleetIQ\""
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    }
    assert_eq!(calls.resolver.load(Ordering::SeqCst), 0);
    assert_eq!(calls.policy.load(Ordering::SeqCst), 0);
    assert_eq!(calls.asset.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn unregistered_identity_and_missing_grant_fail_closed() {
    let calls = Calls::default();
    let no_actor = router(
        None,
        Ok(AccessDecision::Allow),
        Some(sample_asset()),
        calls.clone(),
    );
    let response = no_actor.oneshot(request(PATH, Some(TOKEN))).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(calls.policy.load(Ordering::SeqCst), 0);

    let denied = router(
        Some(actor()),
        Ok(AccessDecision::Deny),
        Some(sample_asset()),
        calls.clone(),
    );
    let response = denied.oneshot(request(PATH, Some(TOKEN))).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(calls.asset.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn policy_failure_never_reads_an_asset_or_exposes_adapter_detail() {
    let calls = Calls::default();
    let router = router(
        Some(actor()),
        Err(TestFailure),
        Some(sample_asset()),
        calls.clone(),
    );
    let response = router.oneshot(request(PATH, Some(TOKEN))).await.unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = to_bytes(response.into_body(), 1024).await.unwrap();
    assert!(!String::from_utf8_lossy(&body).contains("private adapter detail"));
    assert_eq!(calls.asset.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn authorized_asset_query_returns_a_transport_document() {
    let calls = Calls::default();
    let router = router(
        Some(actor()),
        Ok(AccessDecision::Allow),
        Some(sample_asset()),
        calls.clone(),
    );
    let response = router.oneshot(request(PATH, Some(TOKEN))).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        to_bytes(response.into_body(), 2048).await.unwrap(),
        r#"{"id":"asset-1","tenant_id":"tenant-a","name":"Primary machine","asset_type":{"id":"generic.machine","version":1},"external_identifiers":[{"kind":"manufacturer.serial-number","authority":"maker-a","value":"SN-100"}]}"#
    );
    assert_eq!(calls.resolver.load(Ordering::SeqCst), 1);
    assert_eq!(calls.policy.load(Ordering::SeqCst), 1);
    assert_eq!(calls.asset.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn authorized_asset_catalogue_returns_bounded_summaries_and_no_store() {
    let calls = Calls::default();
    let router = router(
        Some(actor()),
        Ok(AccessDecision::Allow),
        Some(sample_asset()),
        calls.clone(),
    );
    let response = router
        .clone()
        .oneshot(request(
            "/api/v1/tenants/tenant-a/assets?limit=1",
            Some(TOKEN),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(body.contains("\"id\":\"asset-1\""));
    assert!(body.contains("\"name\":\"Primary machine\""));
    assert!(!body.contains("external_identifiers"));
    assert!(body.contains("\"next_after\":null"));

    let response = router
        .oneshot(request(
            "/api/v1/tenants/tenant-a/assets?after=asset-1",
            Some(TOKEN),
        ))
        .await
        .unwrap();
    assert_eq!(
        to_bytes(response.into_body(), 4096).await.unwrap(),
        r#"{"assets":[],"next_after":null}"#
    );
    assert_eq!(calls.asset.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn catalogue_rejects_invalid_limits_and_cursor_after_authorization() {
    let calls = Calls::default();
    let router = router(
        Some(actor()),
        Ok(AccessDecision::Allow),
        Some(sample_asset()),
        calls.clone(),
    );
    for query in [
        "limit=0",
        "limit=101",
        "limit=65535",
        "after=%20",
        "unexpected=1",
    ] {
        let response = router
            .clone()
            .oneshot(request(
                &format!("/api/v1/tenants/tenant-a/assets?{query}"),
                Some(TOKEN),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    }
    assert_eq!(calls.asset.load(Ordering::SeqCst), 0);
    let response = router
        .oneshot(request("/api/v1/tenants/tenant-a/assets", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(calls.asset.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn authorized_missing_asset_is_not_found_and_invalid_id_is_rejected() {
    let calls = Calls::default();
    let router = router(
        Some(actor()),
        Ok(AccessDecision::Allow),
        None,
        calls.clone(),
    );
    let response = router
        .clone()
        .oneshot(request(PATH, Some(TOKEN)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = router
        .oneshot(request("/api/v1/tenants/%20/assets/asset-1", Some(TOKEN)))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(calls.asset.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn protected_path_rejects_other_methods_with_problem_details() {
    let router = router(
        Some(actor()),
        Ok(AccessDecision::Allow),
        Some(sample_asset()),
        Calls::default(),
    );
    let response = router
        .oneshot(Request::post(PATH).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(response.headers()[header::ALLOW], "GET, HEAD");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/problem+json"
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn configured_route_reads_only_an_asset_with_current_postgres_grant(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    sqlx::query!("INSERT INTO metadata.tenants ( tenant_id) VALUES ( 'tenant-a'), ( 'tenant-b')")
        .execute(&pool)
        .await?;
    sqlx::query!("INSERT INTO identity.actors ( actor_id) VALUES ( 'actor-a')")
        .execute(&pool)
        .await?;
    sqlx::query!(
        r"
        INSERT INTO identity.external_actor_identities (
            authority_id,
            subject,
            actor_id)
        VALUES (
            'workload',
            'reader',
            'actor-a')
        "
    )
    .execute(&pool)
    .await?;
    sqlx::query!(
        r"
        INSERT INTO identity.tenant_action_grants (
            tenant_id,
            actor_id,
            action)
        VALUES (
            'tenant-a',
            'actor-a',
            'metadata.read')
        "
    )
    .execute(&pool)
    .await?;
    sqlx::query!(
        r"
        INSERT INTO metadata.asset_type_definitions (
            tenant_id,
            type_id,
            version,
            display_name,
            property_count)
        VALUES (
            'tenant-a',
            'generic.machine',
            1,
            'Machine',
            0)
        "
    )
    .execute(&pool)
    .await?;
    PostgresAssetRepository::new(pool.clone())
        .insert(&sample_asset())
        .await?;
    PostgresAssetRepository::new(pool.clone())
        .insert(&Asset::new(
            TenantId::new("tenant-a")?,
            AssetId::new("asset-2")?,
            AssetTypeRef::new(
                AssetTypeId::new("generic.machine")?,
                DefinitionVersion::new(1)?,
            ),
            AssetName::new("Second machine")?,
        ))
        .await?;

    let bearer = crate::ServerConfig::from_values("postgres://localhost/test", "127.0.0.1:0")?
        .with_bearer_identity(TOKEN, "workload", "reader")?
        .bearer_identity()
        .expect("configured credential")
        .clone();
    let router = postgres_asset_router(
        pool.clone(),
        fleetiq_access::CallerAuthenticationService::new(
            crate::bearer_authentication::ConfiguredBearerAuthenticator::new(bearer),
            fleetiq_postgres::PostgresActorIdentityResolver::new(pool.clone()),
        ),
    );
    assert_eq!(
        router
            .clone()
            .oneshot(request(PATH, Some(TOKEN)))
            .await?
            .status(),
        StatusCode::OK
    );
    let response = router
        .clone()
        .oneshot(request(
            "/api/v1/tenants/tenant-a/assets?limit=1",
            Some(TOKEN),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let page = to_bytes(response.into_body(), 4096).await?;
    let page = String::from_utf8_lossy(&page);
    assert!(page.contains("\"id\":\"asset-1\""));
    assert!(page.contains("\"next_after\":\"asset-1\""));
    let response = router
        .clone()
        .oneshot(request(
            "/api/v1/tenants/tenant-a/assets?limit=1&after=asset-1",
            Some(TOKEN),
        ))
        .await?;
    let page = to_bytes(response.into_body(), 4096).await?;
    let page = String::from_utf8_lossy(&page);
    assert!(page.contains("\"id\":\"asset-2\""));
    assert!(page.contains("\"next_after\":null"));
    assert_eq!(
        router
            .clone()
            .oneshot(request(
                "/api/v1/tenants/tenant-b/assets/asset-1",
                Some(TOKEN),
            ))
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );

    sqlx::query!(
        r"
        DELETE FROM identity.tenant_action_grants
        WHERE tenant_id = 'tenant-a'
            AND actor_id = 'actor-a'
            AND action = 'metadata.read'
        "
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        router.oneshot(request(PATH, Some(TOKEN))).await?.status(),
        StatusCode::FORBIDDEN
    );
    Ok(())
}

#[tokio::test]
async fn asset_catalogue_responses_match_published_examples() {
    let contract: serde_json::Value =
        serde_json::from_str(include_str!("../../../../contracts/http/dist/openapi.json")).unwrap();
    let responses = &contract["paths"]["/api/v1/tenants/{tenant_id}/assets"]["get"]["responses"];
    let router = router(
        Some(actor()),
        Ok(AccessDecision::Allow),
        Some(sample_asset()),
        Calls::default(),
    );

    for (path, credential, status) in [
        (
            "/api/v1/tenants/tenant-a/assets?limit=1",
            Some(TOKEN),
            "200",
        ),
        (
            "/api/v1/tenants/tenant-a/assets?limit=0",
            Some(TOKEN),
            "400",
        ),
        ("/api/v1/tenants/tenant-a/assets", None, "401"),
    ] {
        let response = router
            .clone()
            .oneshot(request(path, credential))
            .await
            .unwrap();
        assert_eq!(response.status().as_str(), status);
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        let documented = &responses[status];
        let documented = documented["$ref"].as_str().map_or(documented, |reference| {
            contract.pointer(reference.trim_start_matches('#')).unwrap()
        });
        let media = if status == "200" {
            "application/json"
        } else {
            "application/problem+json"
        };
        assert_eq!(
            body, documented["content"][media]["example"],
            "{path} must match the published {status} example"
        );
    }
}

#[tokio::test]
async fn exact_asset_response_matches_published_example() {
    let response = router(
        Some(actor()),
        Ok(AccessDecision::Allow),
        Some(sample_asset()),
        Calls::default(),
    )
    .oneshot(request(PATH, Some(TOKEN)))
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    assert_published_example(&body, "/api/v1/tenants/{tenant_id}/assets/{asset_id}");
}
