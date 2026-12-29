//! Device evidence under protocol management; broader operational samples live
//! in `work_diagnostics` under independent operations.read authority.
mod dto;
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
    AuthorizedTenant, ManageProtocols, TenantAuthorizationError, TenantAuthorizationService,
};
use fleetiq_domain::{AssetId, TenantId};
use fleetiq_ingestion::IngestionDiagnosticsService;
use fleetiq_postgres::{PostgresIngestionDiagnostics, PostgresTenantAccessPolicy};
use fleetiq_telemetry::AcceptedMessageId;
use sqlx::PgPool;
use std::sync::Arc;
struct Context<A> {
    authentication: A,
    authorization: TenantAuthorizationService<PostgresTenantAccessPolicy>,
    diagnostics: IngestionDiagnosticsService<PostgresIngestionDiagnostics>,
}

#[derive(Clone, Copy)]
enum View {
    Ingestion,
    Mqtt,
    Canrover,
    Frame,
}

type DevicePath = Result<Path<(String, String)>, PathRejection>;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FrameQuery {
    message_id: String,
}

pub(crate) fn router<A: RequestAuthenticator + 'static>(pool: PgPool, authentication: A) -> Router {
    let context = Arc::new(Context {
        authentication,
        authorization: TenantAuthorizationService::new(PostgresTenantAccessPolicy::new(
            pool.clone(),
        )),
        diagnostics: IngestionDiagnosticsService::new(PostgresIngestionDiagnostics::new(pool)),
    });
    let endpoint = |view| {
        get(find::<A>)
            .fallback(protected_request::resource_method_not_allowed)
            .with_state((Arc::clone(&context), view))
    };
    Router::new()
        .route(
            "/api/v1/tenants/{tenant_id}/assets/{asset_id}/ingestion-diagnostics",
            endpoint(View::Ingestion),
        )
        .route(
            "/api/v1/tenants/{tenant_id}/assets/{asset_id}/ingestion-diagnostics/mqtt",
            endpoint(View::Mqtt),
        )
        .route(
            "/api/v1/tenants/{tenant_id}/assets/{asset_id}/ingestion-diagnostics/canrover",
            endpoint(View::Canrover),
        )
        .route(
            "/api/v1/tenants/{tenant_id}/assets/{asset_id}/ingestion-diagnostics/frame",
            endpoint(View::Frame),
        )
}

async fn authorize<A: RequestAuthenticator>(
    context: &Context<A>,
    headers: &HeaderMap,
    path: &DevicePath,
) -> Result<AuthorizedTenant<ManageProtocols>, ProtectedRequestError> {
    let actor = protected_request::authenticate(headers, &context.authentication).await?;
    let tenant = path
        .as_ref()
        .ok()
        .and_then(|p| TenantId::new(p.0.0.as_str()).ok())
        .ok_or(ProtectedRequestError::Forbidden)?;
    context
        .authorization
        .authorize::<ManageProtocols>(actor, tenant)
        .await
        .map_err(|e| match e {
            TenantAuthorizationError::Denied => ProtectedRequestError::Forbidden,
            TenantAuthorizationError::Policy(_) => ProtectedRequestError::Internal,
        })
}

fn invalid_request() -> Response {
    protected_request::problem(
        StatusCode::BAD_REQUEST,
        protected_request::BAD_REQUEST,
        "Invalid request",
    )
}

async fn find<A: RequestAuthenticator>(
    State((context, view)): State<(Arc<Context<A>>, View)>,
    headers: HeaderMap,
    path: DevicePath,
    uri: Uri,
) -> Result<Response, ProtectedRequestError> {
    let authorization = authorize(&context, &headers, &path).await?;
    let Some(device) = path
        .as_ref()
        .ok()
        .and_then(|p| AssetId::new(p.0.1.as_str()).ok())
    else {
        return Ok(invalid_request());
    };
    let response = match view {
        View::Frame => {
            let Some(message) = Query::<FrameQuery>::try_from_uri(&uri)
                .ok()
                .and_then(|q| AcceptedMessageId::new(q.0.message_id).ok())
            else {
                return Ok(invalid_request());
            };
            let actor = authorization.actor_id().clone();
            let frame = context
                .diagnostics
                .frame(authorization, &device, &message)
                .await;
            // Recheck the same actor even for an absent frame before disclosing the outcome.
            let current = authorize(&context, &headers, &path).await?;
            if current.actor_id() != &actor {
                return Err(ProtectedRequestError::Forbidden);
            }
            frame.map(|row| row.map(|r| Json(dto::Frame::from(r)).into_response()))
        }
        View::Canrover => context
            .diagnostics
            .canrover(authorization, &device)
            .await
            .map(|snapshot| snapshot.map(|row| Json(dto::CanroverBody::from(row)).into_response())),
        View::Ingestion | View::Mqtt => {
            context
                .diagnostics
                .find(authorization, &device)
                .await
                .map(|snapshot| {
                    snapshot.map(|row| {
                        if matches!(view, View::Mqtt) {
                            Json(dto::MqttSnapshotBody::from(row)).into_response()
                        } else {
                            Json(dto::SnapshotBody::from(row)).into_response()
                        }
                    })
                })
        }
    }
    .map_err(|_| ProtectedRequestError::Internal)?;
    match response {
        Some(body) => Ok(protected_request::no_store(body)),
        None => Ok(protected_request::problem(
            StatusCode::NOT_FOUND,
            protected_request::NOT_FOUND,
            "Resource not found",
        )),
    }
}
