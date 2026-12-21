//! HTTP health-surface tests at the router boundary.

use std::error::Error;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use fleetiq_server::health_router;
use sqlx::{PgPool, postgres::PgPoolOptions};
use tower::ServiceExt;

#[tokio::test]
async fn liveness_does_not_depend_on_postgresql() -> Result<(), Box<dyn Error>> {
    let pool = PgPoolOptions::new().connect_lazy("postgres://unused:unused@127.0.0.1:1/unused")?;

    let response = health_router(pool)
        .oneshot(Request::get("/health/live").body(Body::empty())?)
        .await?;

    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn readiness_tracks_postgresql_availability(pool: PgPool) -> Result<(), Box<dyn Error>> {
    let ready_response = health_router(pool.clone())
        .oneshot(Request::get("/health/ready").body(Body::empty())?)
        .await?;
    assert_eq!(ready_response.status(), StatusCode::NO_CONTENT);

    pool.close().await;
    let unavailable_response = health_router(pool)
        .oneshot(Request::get("/health/ready").body(Body::empty())?)
        .await?;
    assert_eq!(
        unavailable_response.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn readiness_rejects_schema_drift_while_liveness_remains_available(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    corrupt_checksum(&pool).await?;
    check_health(pool).await
}

#[test]
#[ignore = "opt-in local fixture timing"]
fn measure_fixture_phases() -> Result<(), Box<dyn Error>> {
    fleetiq_postgres_test_support::measure(
        module_path!(),
        &fleetiq_postgres::MIGRATOR,
        corrupt_checksum,
        check_health,
    )
}

#[test]
#[ignore = "opt-in local template pilot"]
fn pilot_fixture() -> Result<(), Box<dyn Error>> {
    fleetiq_postgres_test_support::pilot_fixture(corrupt_checksum, check_health)
}

#[test]
#[ignore = "opt-in local template pilot"]
fn pilot_migrate() -> Result<(), Box<dyn Error>> {
    fleetiq_postgres_test_support::pilot_migrate(&fleetiq_postgres::MIGRATOR)
}

async fn corrupt_checksum(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    sqlx::query!(
        "UPDATE public._sqlx_migrations SET checksum = decode('00', 'hex') WHERE version = 1"
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn check_health(pool: PgPool) -> Result<(), Box<dyn Error>> {
    let router = health_router(pool);
    for (path, expected) in [
        ("/health/live", StatusCode::NO_CONTENT),
        ("/health/ready", StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let response = router
            .clone()
            .oneshot(Request::get(path).body(Body::empty())?)
            .await?;
        assert_eq!(response.status(), expected);
    }
    Ok(())
}
