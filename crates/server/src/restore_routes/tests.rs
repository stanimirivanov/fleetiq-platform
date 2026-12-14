//! Protected restore requests against the real durable and object boundaries.
#[path = "../../../archive/tests/support/provider.rs"]
mod provider;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
};
use fleetiq_access::CallerAuthenticationService;
use fleetiq_archive::{
    decode, encode,
    objects::{ArchiveObjectError, ArchiveObjectRef, ImmutableArchiveObjects, S3ArchiveConfig},
};
use fleetiq_domain::{AssetId, SignalTarget, TenantId};
use fleetiq_history::{
    StoredPropertyChange,
    archive_work::{ArchiveClaim, ArchiveSegmentStore, ArchiveWorkRepository},
    restore::RestoreTicket,
};
use fleetiq_postgres::{PostgresActorIdentityResolver, PostgresArchiveWork};
use serde_json::Value;
use sqlx::PgPool;
use tower::ServiceExt;

const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const ROOT: &str = "/api/v1/tenants/tenant-a/restores/manifests";

fn workload_config() -> crate::ServerConfig {
    crate::ServerConfig::from_values("postgres://localhost/test", "127.0.0.1:0")
        .unwrap()
        .with_bearer_identity(TOKEN, "workload", "operator")
        .unwrap()
}

fn app(pool: &PgPool, archive: Option<S3ArchiveConfig>) -> Router {
    let config = workload_config();
    crate::restore_routes::router(
        pool.clone(),
        CallerAuthenticationService::new(
            crate::bearer_authentication::ConfiguredBearerAuthenticator::new(
                config.bearer_identity().unwrap().clone(),
            ),
            PostgresActorIdentityResolver::new(pool.clone()),
        ),
        crate::mutation_guard::MutationGuard::Browser {
            public_origin: "https://fleet.example".into(),
        },
        archive,
    )
}

async fn send(app: &Router, method: Method, path: &str, marker: bool) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {TOKEN}"));
    if marker {
        request = request
            .header("origin", "https://fleet.example")
            .header("x-fleetiq-csrf", "1");
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    (
        response.status(),
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap(),
    )
}

async fn seed_history(pool: &PgPool) {
    sqlx::raw_sql(include_str!(
        "../../../postgres/tests/property_history/topology.sql"
    ))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        r"
        INSERT INTO history.lifecycle_policies (
            tenant_id,
            revision,
            actor_id,
            hot_days,
            archive_days,
            max_jobs,
            max_bytes)
        VALUES (
            'tenant-a',
            1,
            'operator-a',
            7,
            30,
            4,
            16777216)
        "
    )
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn authorized_restore_replays_and_reports_exact_availability(pool: PgPool) {
    seed_history(&pool).await;
    let fixture = provider::Provider::start().await;
    let tenant = TenantId::new("tenant-a").unwrap();
    let archive = PostgresArchiveWork::new(pool.clone());
    let ArchiveClaim::Claimed(selection) = archive.claim(&tenant).await.unwrap() else {
        panic!("archive selection");
    };
    let objects = ImmutableArchiveObjects::connect(fixture.config()).unwrap();
    let object = objects.store(&tenant, &selection.changes).await.unwrap();
    assert!(archive.complete(&selection, object).await.unwrap());
    let manifest = selection.job_id;
    let put = format!("{ROOT}/{manifest}/requests/0");
    let get = format!("{ROOT}/{manifest}/generations/1");
    let protected = app(&pool, Some(fixture.config()));
    assert_eq!(
        send(&protected, Method::PUT, &put, true).await.0,
        StatusCode::FORBIDDEN
    );
    sqlx::query!("INSERT INTO identity.tenant_action_grants VALUES ( 'tenant-a', 'operator-a', 'operations.manage')")
        .execute(&pool).await.unwrap();
    assert_eq!(
        send(&protected, Method::PUT, &put, false).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(&app(&pool, None), Method::PUT, &put, true).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        send(&protected, Method::PUT, &format!("{put}?extra=1"), true)
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(&protected, Method::GET, &get, false).await.0,
        StatusCode::NOT_FOUND
    );
    fixture.pause();
    let (status, pending) = send(&protected, Method::PUT, &put, true).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(pending["manifest_id"], manifest.to_string());
    assert_eq!(pending["restore_generation"], "1");
    assert_eq!(pending["state"], "pending");
    assert_eq!(
        send(&protected, Method::PUT, &put, true).await,
        (StatusCode::ACCEPTED, pending)
    );
    fixture.resume();
    let ready = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let (status, receipt) = send(&protected, Method::GET, &get, false).await;
            assert_eq!(status, StatusCode::OK);
            if receipt["state"] == "ready" {
                break receipt;
            }
            assert_eq!(receipt["state"], "pending");
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        send(&protected, Method::PUT, &put, true).await,
        (StatusCode::ACCEPTED, ready.clone())
    );
    crate::contract_test_support::assert_published_example(
        &serde_json::to_vec(&ready).unwrap(),
        "/api/v1/tenants/{tenant_id}/restores/manifests/{manifest_id}/generations/{restore_generation}",
    );
    let newer = format!("{ROOT}/{manifest}/requests/1");
    assert_eq!(
        send(&protected, Method::PUT, &newer, true).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        send(
            &protected,
            Method::GET,
            &get.replace("tenant-a", "tenant-b"),
            false
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    expire_restore(&pool, &tenant, RestoreTicket::new(manifest, 1).unwrap())
        .await
        .unwrap();
    let (status, expired) = send(&protected, Method::PUT, &put, true).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(expired["state"], "expired");
    assert_eq!(expired["restore_generation"], "1");
    sqlx::query!("DELETE FROM identity.tenant_action_grants WHERE tenant_id = 'tenant-a' AND action = 'telemetry.read'")
        .execute(&pool).await.unwrap();
    assert_eq!(
        send(&protected, Method::GET, &get, false).await.0,
        StatusCode::FORBIDDEN
    );
    fixture.close();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn published_archive_evidence_is_exact_scoped_and_expires_on_the_read_path(
    pool: PgPool,
) -> Result<(), Box<dyn std::error::Error>> {
    use fleetiq_history::restore::RestoreTick;
    use fleetiq_postgres::PostgresRestore;

    const HISTORY: &str =
        "/api/v1/tenants/tenant-a/assets/asset-a/properties/electrical.voltage/versions/1";
    seed_history(&pool).await;
    let app = crate::application_router(pool.clone(), &workload_config()).await?;
    let (status, before) = send(
        &app,
        Method::GET,
        &format!("{HISTORY}/history?start_at_ms=0&end_at_ms=3000&limit=2"),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let expected = before["changes"].as_array().unwrap();
    assert_eq!(expected.len(), 2);
    assert_ne!(expected[0]["interpretation"], expected[1]["interpretation"]);

    let fixture = provider::Provider::start().await;
    let tenant = TenantId::new("tenant-a")?;
    let other_tenant = TenantId::new("tenant-b")?;
    let (job_id, object, bytes) =
        publish_and_read_back(&pool, &fixture, &tenant, &other_tenant).await?;

    let restores = PostgresRestore::new(pool.clone());
    let ticket = restores.request(&tenant, job_id, 0).await?;
    let generation = ticket.generation();
    let lookup = |row: &Value| {
        let interpretation = row["interpretation"].as_str().unwrap();
        format!(
            "{HISTORY}/interpretations/{interpretation}?manifest_id={job_id}&restore_generation={generation}"
        )
    };
    let corrupt = different_archive_bytes(&tenant, &bytes)?;
    fixture
        .raw(reqwest::Method::PUT, object.key(), corrupt)
        .await?
        .error_for_status()?;
    let objects = ImmutableArchiveObjects::connect(fixture.config())?;
    assert_eq!(
        objects.get(&tenant, &object).await,
        Err(ArchiveObjectError::Integrity)
    );
    assert!(
        crate::restore_once(pool.clone(), fixture.config(), &tenant, &ticket)
            .await
            .is_err()
    );
    for row in expected {
        assert_eq!(
            send(&app, Method::GET, &lookup(row), false).await.0,
            StatusCode::NOT_FOUND
        );
    }

    fixture
        .raw(reqwest::Method::PUT, object.key(), bytes)
        .await?
        .error_for_status()?;
    assert_eq!(
        crate::restore_once(pool.clone(), fixture.config(), &tenant, &ticket).await?,
        RestoreTick::Ready
    );
    for row in expected {
        assert_eq!(
            send(&app, Method::GET, &lookup(row), false).await,
            (StatusCode::OK, row.clone())
        );
    }
    sqlx::query!(
        "INSERT INTO identity.tenant_action_grants VALUES ( 'tenant-b', 'operator-a', 'telemetry.read')",
    )
    .execute(&pool)
    .await?;
    let exact = lookup(&expected[0]);
    for outside_scope in [
        exact.replace("/tenants/tenant-a/", "/tenants/tenant-b/"),
        exact.replace("/assets/asset-a/", "/assets/asset-b/"),
        exact.replace(
            &format!("restore_generation={generation}"),
            &format!("restore_generation={}", generation + 1),
        ),
    ] {
        assert_eq!(
            send(&app, Method::GET, &outside_scope, false).await.0,
            StatusCode::NOT_FOUND
        );
    }

    expire_restore(&pool, &tenant, ticket).await?;
    for row in expected {
        assert_eq!(
            send(&app, Method::GET, &lookup(row), false).await.0,
            StatusCode::NOT_FOUND
        );
    }
    fixture.close();
    Ok(())
}

fn different_archive_bytes(
    tenant: &TenantId,
    bytes: &[u8],
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    // A valid encode with the same length can only be rejected by the object digest.
    let mut changed_rows = decode(tenant, bytes)?;
    let row = &changed_rows[0];
    assert_eq!(row.target().asset_id().as_str(), "asset-a");
    changed_rows[0] = StoredPropertyChange::new(
        row.id().clone(),
        row.observation().clone(),
        SignalTarget::new(AssetId::new("asset-b")?, row.target().property().clone()),
        row.event_at(),
        row.first_resolution(),
    )?;
    let corrupt = encode(tenant, &changed_rows)?;
    assert_eq!(decode(tenant, &corrupt)?, changed_rows);
    assert_eq!(corrupt.len(), bytes.len());
    assert_ne!(corrupt, bytes);
    Ok(corrupt)
}

async fn publish_and_read_back(
    pool: &PgPool,
    fixture: &provider::Provider,
    tenant: &TenantId,
    other_tenant: &TenantId,
) -> Result<(i64, ArchiveObjectRef, Vec<u8>), Box<dyn std::error::Error>> {
    use fleetiq_history::archive_work::ArchiveTick;
    use sha2::{Digest, Sha256};

    assert_eq!(
        crate::archive_once(pool.clone(), fixture.config(), tenant).await?,
        ArchiveTick::Published
    );
    let job_id = sqlx::query_scalar!(
        "SELECT job_id FROM history.archive_jobs WHERE tenant_id = $1",
        tenant.as_str(),
    )
    .fetch_one(pool)
    .await?;
    let archive = PostgresArchiveWork::new(pool.clone());
    let manifest = archive.manifest(tenant, job_id).await?.unwrap();
    assert_eq!(manifest.job_id, job_id);
    assert_eq!(manifest.members, 2);
    assert!(archive.manifest(other_tenant, job_id).await?.is_none());
    let object = ArchiveObjectRef::new(
        tenant.clone(),
        manifest.object.digest(),
        u64::try_from(manifest.object.bytes())?,
    )?;
    let objects = ImmutableArchiveObjects::connect(fixture.config())?;
    let bytes = objects.get(tenant, &object).await?;
    assert_eq!(i64::try_from(bytes.len())?, manifest.object.bytes());
    assert_eq!(
        <[u8; 32]>::from(Sha256::digest(&bytes)),
        manifest.object.digest()
    );

    Ok((manifest.job_id, object, bytes))
}

async fn expire_restore(
    pool: &PgPool,
    tenant: &TenantId,
    ticket: RestoreTicket,
) -> Result<(), sqlx::Error> {
    let expired = sqlx::query!(
        r"
        UPDATE
            history.restore_jobs
        SET expires_at = clock_timestamp()
        WHERE tenant_id = $1
            AND manifest_id = $2
            AND request_generation = $3
        ",
        tenant.as_str(),
        ticket.manifest(),
        ticket.generation(),
    )
    .execute(pool)
    .await?;
    assert_eq!(expired.rows_affected(), 1);
    Ok(())
}
