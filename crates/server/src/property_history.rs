//! Thin HTTP adapter for protected immutable history; no semantic resolution.
mod admission;
mod budget;
mod coordinated;
mod cursor;
pub mod delegated;
pub(crate) mod dto;
mod handlers;
mod restored;
mod summaries;
#[cfg(test)]
mod tests;
use crate::protected_request::{RequestAuthenticator, protected_method_not_allowed};
use axum::{Router, routing::get};
use fleetiq_access::TenantAuthorizationService;
use fleetiq_history::PropertyHistoryService;
use fleetiq_postgres::{PostgresAssetPropertyChangeView, PostgresTenantAccessPolicy};
use sqlx::PgPool;
use std::sync::Arc;
struct Context<A> {
    guard: crate::mutation_guard::MutationGuard,
    current: fleetiq_postgres::PostgresCurrentStateRepository,
    frames: admission::Frames,
    summaries: fleetiq_history::summary_read::NumericSummaryService<
        fleetiq_postgres::PostgresNumericSummaries,
    >,
    authentication: A,
    authorization: TenantAuthorizationService<PostgresTenantAccessPolicy>,
    budgets: fleetiq_postgres::PostgresHistoryBudgets,
    restores: fleetiq_postgres::PostgresRestore,
    exact: PostgresAssetPropertyChangeView,
    history: PropertyHistoryService<PostgresAssetPropertyChangeView>,
}
pub(crate) fn router<A: RequestAuthenticator + 'static>(
    pool: PgPool,
    authentication: A,
    guard: crate::mutation_guard::MutationGuard,
) -> Router {
    Router::new()
        .route("/api/v1/tenants/{tenant_id}/telemetry/query",
            axum::routing::post(coordinated::read::<A>).fallback(crate::protected_request::resource_method_not_allowed)
            .layer(axum::extract::DefaultBodyLimit::max(65536)))
        .route("/api/v1/tenants/{tenant_id}/assets/{asset_id}/properties/{property_id}/versions/{version}/summaries", get(summaries::list::<A>).fallback(protected_method_not_allowed))
        .route("/api/v1/tenants/{tenant_id}/assets/{asset_id}/properties/{property_id}/versions/{version}/history",
            get(handlers::list::<A>).fallback(protected_method_not_allowed))
        .route("/api/v1/tenants/{tenant_id}/assets/{asset_id}/properties/{property_id}/versions/{version}/interpretations/{interpretation}",
            get(handlers::find::<A>).fallback(protected_method_not_allowed))
        .with_state(Arc::new(Context {
            guard, current:fleetiq_postgres::PostgresCurrentStateRepository::new(pool.clone()),
            frames:admission::Frames::new(),
            summaries: fleetiq_history::summary_read::NumericSummaryService::new(fleetiq_postgres::PostgresNumericSummaries::new(pool.clone())),
            authentication, authorization: TenantAuthorizationService::new(PostgresTenantAccessPolicy::new(pool.clone())),
            budgets: fleetiq_postgres::PostgresHistoryBudgets::new(pool.clone()),
            restores: fleetiq_postgres::PostgresRestore::new(pool.clone()),
            exact: PostgresAssetPropertyChangeView::new(pool.clone()),
    history: PropertyHistoryService::new(PostgresAssetPropertyChangeView::new(pool)),
        }))
}
