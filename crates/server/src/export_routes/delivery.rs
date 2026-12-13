//! Authorize and admit bounded export attachment downloads.
mod body;

use super::{Context, Scope, authorize, dto, problem, ticket};
use crate::protected_request::{self, ProtectedRequestError, RequestAuthenticator};
use axum::{
    body::{Body, Bytes},
    extract::{
        Path, Query, State,
        rejection::{PathRejection, QueryRejection},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use fleetiq_history::{exports::ExportStatus, lifecycle::BudgetAdmission};
use fleetiq_postgres::PostgresHistoryBudgets;
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

pub(super) async fn download<A: RequestAuthenticator>(
    State(ctx): State<Arc<Context<A>>>,
    headers: HeaderMap,
    path: Result<Path<Scope>, PathRejection>,
    query: Result<Query<dto::Empty>, QueryRejection>,
) -> Result<Response, ProtectedRequestError> {
    let deadline = Instant::now() + Duration::from_secs(5);
    tokio::time::timeout_at(deadline, prepare(ctx, headers, path, query, deadline))
        .await
        .map_err(|_| ProtectedRequestError::Internal)?
}
async fn prepare<A: RequestAuthenticator>(
    ctx: Arc<Context<A>>,
    headers: HeaderMap,
    path: Result<Path<Scope>, PathRejection>,
    query: Result<Query<dto::Empty>, QueryRejection>,
    deadline: Instant,
) -> Result<Response, ProtectedRequestError> {
    let read = authorize(&ctx, &headers, path.as_ref().map_or("", |p| p.0.0.as_str())).await?;
    let tenant = read.tenant_id().clone();
    let (Ok(Path((_, id))), Ok(Query(_))) = (path, query) else {
        return Ok(problem(StatusCode::BAD_REQUEST, "Invalid request"));
    };
    let Some(ticket) = ticket(&id) else {
        return Ok(problem(StatusCode::BAD_REQUEST, "Invalid export identity"));
    };
    let Some(info) = ctx
        .store
        .describe_authorized(read, ticket)
        .await
        .map_err(|_| ProtectedRequestError::Internal)?
    else {
        return Ok(problem(StatusCode::NOT_FOUND, "Resource not found"));
    };
    match info.status {
        ExportStatus::Ready => {}
        ExportStatus::Pending => return Ok(problem(StatusCode::CONFLICT, "Export not ready")),
        _ => return Ok(problem(StatusCode::GONE, "Export unavailable")),
    }
    if headers.contains_key(header::RANGE) {
        let mut r = problem(
            StatusCode::RANGE_NOT_SATISFIABLE,
            "Export ranges are unsupported",
        );
        r.headers_mut().insert(
            header::CONTENT_RANGE,
            format!("bytes */{}", info.file_bytes)
                .parse()
                .map_err(|_| ProtectedRequestError::Internal)?,
        );
        return Ok(r);
    }
    let Ok(permit) = ctx.downloads.clone().try_acquire_owned() else {
        return Ok(problem(
            StatusCode::TOO_MANY_REQUESTS,
            "Export transfers busy",
        ));
    };
    let budget = PostgresHistoryBudgets::new(ctx.pool.clone());
    let BudgetAdmission::Reserved(reservation) = budget
        .reserve(&tenant, 2_097_152)
        .await
        .map_err(|_| ProtectedRequestError::Internal)?
    else {
        return Ok(problem(
            StatusCode::TOO_MANY_REQUESTS,
            "Export transfer budget unavailable",
        ));
    };
    let artifact = ctx.store.artifact(&tenant, ticket).await;
    let artifact = match artifact {
        Ok(Some(a)) => a,
        other => {
            budget
                .release(&tenant, reservation)
                .await
                .map_err(|_| ProtectedRequestError::Internal)?;
            return match other {
                Ok(None) => Ok(problem(StatusCode::GONE, "Export unavailable")),
                _ => Err(ProtectedRequestError::Internal),
            };
        }
    };
    let now = i64::try_from(time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000)
        .map_err(|_| ProtectedRequestError::Internal)?;
    let remaining = artifact.expires_at_ms().saturating_sub(now);
    let expires = Instant::now() + Duration::from_millis(u64::try_from(remaining).unwrap_or(0));
    let bytes = Bytes::from(artifact.into_bytes());
    let length = bytes.len();
    let body = body::stream(
        bytes,
        permit,
        budget,
        tenant,
        reservation,
        deadline.min(expires),
    );
    attachment(body, ticket.id(), length)
}
fn attachment(body: Body, id: i64, length: usize) -> Result<Response, ProtectedRequestError> {
    let mut response = body.into_response();
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        const { HeaderValue::from_static("application/vnd.apache.parquet") },
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        format!("attachment; filename=\"fleetiq-export-{id}.parquet\"")
            .parse()
            .map_err(|_| ProtectedRequestError::Internal)?,
    );
    h.insert(
        header::CONTENT_LENGTH,
        length
            .to_string()
            .parse()
            .map_err(|_| ProtectedRequestError::Internal)?,
    );
    h.insert(
        header::ACCEPT_RANGES,
        const { HeaderValue::from_static("none") },
    );
    h.insert(
        "x-content-type-options",
        const { HeaderValue::from_static("nosniff") },
    );
    Ok(protected_request::no_store(response))
}

pub(super) async fn head<A: RequestAuthenticator>(
    State(ctx): State<Arc<Context<A>>>,
    headers: HeaderMap,
    path: Result<Path<Scope>, PathRejection>,
    query: Result<Query<dto::Empty>, QueryRejection>,
) -> Result<Response, ProtectedRequestError> {
    tokio::time::timeout(Duration::from_secs(5), async {
        let read = authorize(&ctx, &headers, path.as_ref().map_or("", |p| p.0.0.as_str())).await?;
        let (Ok(Path((_, id))), Ok(Query(_))) = (path, query) else {
            return Ok(problem(StatusCode::BAD_REQUEST, "Invalid request"));
        };
        let Some(ticket) = ticket(&id) else {
            return Ok(problem(StatusCode::BAD_REQUEST, "Invalid export identity"));
        };
        let Some(info) = ctx
            .store
            .describe_authorized(read, ticket)
            .await
            .map_err(|_| ProtectedRequestError::Internal)?
        else {
            return Ok(problem(StatusCode::NOT_FOUND, "Resource not found"));
        };
        match info.status {
            ExportStatus::Ready => attachment(
                Body::empty(),
                ticket.id(),
                usize::try_from(info.file_bytes).map_err(|_| ProtectedRequestError::Internal)?,
            ),
            ExportStatus::Pending => Ok(problem(StatusCode::CONFLICT, "Export not ready")),
            _ => Ok(problem(StatusCode::GONE, "Export unavailable")),
        }
    })
    .await
    .map_err(|_| ProtectedRequestError::Internal)?
}
