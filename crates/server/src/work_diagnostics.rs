//! Tenant operational evidence, distinct from device diagnostics and health probes.
#[cfg(test)]
mod tests;
use crate::protected_request::{self, ProtectedRequestError, RequestAuthenticator};
use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::PathRejection},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::get,
};
use fleetiq_access::{
    AuthorizedTenant, ReadOperations, TenantAuthorizationError, TenantAuthorizationService,
};
use fleetiq_domain::TenantId;
use fleetiq_postgres::{PostgresTenantAccessPolicy, PostgresWorkDiagnostics};
use serde_json::json;
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
struct Context<A> {
    authentication: A,
    authorization: TenantAuthorizationService<PostgresTenantAccessPolicy>,
    diagnostics: PostgresWorkDiagnostics,
}
pub(crate) fn router<A: RequestAuthenticator + 'static>(pool: PgPool, authentication: A) -> Router {
    Router::new()
        .route(
            "/api/v1/tenants/{tenant_id}/work-diagnostics",
            get(find::<A>).fallback(protected_request::resource_method_not_allowed),
        )
        .route(
            "/api/v1/tenants/{tenant_id}/work-diagnostics/replay-attempts",
            get(attempts::<A>).fallback(protected_request::resource_method_not_allowed),
        )
        .with_state(Arc::new(Context {
            authentication,
            authorization: TenantAuthorizationService::new(PostgresTenantAccessPolicy::new(
                pool.clone(),
            )),
            diagnostics: PostgresWorkDiagnostics::new(pool),
        }))
}
type TenantPath = Result<Path<String>, PathRejection>;

async fn authorize<A: RequestAuthenticator>(
    context: &Context<A>,
    headers: &HeaderMap,
    path: &TenantPath,
) -> Result<AuthorizedTenant<ReadOperations>, ProtectedRequestError> {
    let actor = protected_request::authenticate(headers, &context.authentication).await?;
    let tenant = path
        .as_ref()
        .ok()
        .and_then(|p| TenantId::new(p.0.as_str()).ok())
        .ok_or(ProtectedRequestError::Forbidden)?;
    context
        .authorization
        .authorize::<ReadOperations>(actor, tenant)
        .await
        .map_err(|e| match e {
            TenantAuthorizationError::Denied => ProtectedRequestError::Forbidden,
            TenantAuthorizationError::Policy(_) => ProtectedRequestError::Internal,
        })
}
async fn find<A: RequestAuthenticator>(
    State(context): State<Arc<Context<A>>>,
    headers: HeaderMap,
    path: TenantPath,
) -> Result<Response, ProtectedRequestError> {
    let auth = authorize(&context, &headers, &path).await?;
    let snapshot = tokio::time::timeout(Duration::from_secs(5), context.diagnostics.snapshot(auth))
        .await
        .map_err(|_| ProtectedRequestError::Internal)?
        .map_err(|_| ProtectedRequestError::Internal)?;
    let queues: Vec<_> = snapshot
        .queues
        .into_iter()
        .map(|q| json!({
        "kind":q.kind,"sampled":q.sampled,"eligible":q.eligible,"leased":q.leased,"failed":q.failed,"blocked":q.blocked,"deferred":q.deferred,
        "max_attempts":q.max_attempts,"oldest_sampled_eligible_at_ms":q.oldest_sampled_eligible_at_ms.map(|ms|ms.to_string()),
        "failure_categories":q.failure_categories,"truncated":q.truncated
    }))
        .collect();
    Ok(protected_request::no_store(Json(json!({"observed_at_ms":snapshot.observed_at_ms.to_string(),"worker_liveness":"not_observed","notification_seeding":"not_observed","sample_limit":64,"queues":queues})).into_response()))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AttemptsQuery {
    message_id: String,
}

async fn attempts<A: RequestAuthenticator>(
    State(context): State<Arc<Context<A>>>,
    headers: HeaderMap,
    path: TenantPath,
    uri: Uri,
) -> Result<Response, ProtectedRequestError> {
    let auth = authorize(&context, &headers, &path).await?;
    let Some(message) = Query::<AttemptsQuery>::try_from_uri(&uri)
        .ok()
        .and_then(|q| fleetiq_telemetry::AcceptedMessageId::new(q.0.message_id).ok())
    else {
        return Ok(protected_request::problem(
            StatusCode::BAD_REQUEST,
            protected_request::BAD_REQUEST,
            "Invalid request",
        ));
    };
    let actor = auth.actor_id().clone();
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        context.diagnostics.replay_attempts(auth, &message),
    )
    .await
    .map_err(|_| ProtectedRequestError::Internal)?
    .map_err(|_| ProtectedRequestError::Internal)?;
    if authorize(&context, &headers, &path).await?.actor_id() != &actor {
        return Err(ProtectedRequestError::Forbidden);
    }
    let Some(page) = result else {
        return Ok(protected_request::problem(
            StatusCode::NOT_FOUND,
            protected_request::NOT_FOUND,
            "Resource not found",
        ));
    };
    let attempts: Vec<_> = page
        .attempts
        .iter()
        .map(|a| {
            json!({
                "generation": a.generation.to_string(),
                "claimed_at_ms": a.claimed_at_ms.to_string(),
                "closed_at_ms": a.closed_at_ms.map(|n| n.to_string()),
                "database_elapsed_ms": a.database_elapsed_ms().map(|n| n.to_string()),
                "worker_elapsed_us": a.worker_elapsed_us.map(|n| n.to_string()),
                "outcome": a.outcome,
            })
        })
        .collect();
    Ok(protected_request::no_store(
        Json(json!({
            "message_id": message.as_str(),
            "database_clock": "postgresql_unix_ms",
            "worker_clock": "monotonic_us",
            "attempts": attempts,
            "truncated": page.truncated,
        }))
        .into_response(),
    ))
}
