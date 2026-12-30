//! Tenant-scoped immutable dashboard definitions.
use fleetiq_access::{AuthorizedTenant, CreateDashboards, EditDashboards};
use fleetiq_domain::DashboardId;
use serde_json::Value;
use sqlx::PgPool;

/// Exact authority for a create or edit. The database verifies the revision too.
#[derive(Debug)]
pub enum DashboardWrite {
    /// Append the first revision.
    Create(AuthorizedTenant<CreateDashboards>),
    /// Append a successor.
    Edit(AuthorizedTenant<EditDashboards>),
}

/// Failure categories safe for the transport to distinguish.
#[derive(Debug)]
pub enum DashboardError {
    /// The caller lost authority before the command committed.
    Denied,
    /// Another author, different content or missing predecessor.
    Conflict,
    /// Invalid versioned document.
    Invalid,
    /// Failed to persist or reconstruct evidence.
    Storage,
}

/// Append a single draft, retaining the original receipt on retry.
///
/// # Errors
/// Returns a bounded failure on rejected commands or storage errors.
pub async fn append_dashboard(
    pool: &PgPool,
    grant: DashboardWrite,
    id: &DashboardId,
    revision: u32,
    definition: Value,
) -> Result<(), DashboardError> {
    let (tenant, actor) = match &grant {
        DashboardWrite::Create(auth) if revision == 1 => (auth.tenant_id(), auth.actor_id()),
        DashboardWrite::Edit(auth) if revision > 1 => (auth.tenant_id(), auth.actor_id()),
        _ => return Err(DashboardError::Denied),
    };
    let accepted = sqlx::query_scalar!(
        r#"SELECT metadata.append_dashboard ($1, $2, $3, $4, $5) AS "accepted!""#,
        tenant.as_str(),
        id.as_str(),
        i64::from(revision),
        actor.as_str(),
        definition
    )
    .fetch_one(pool)
    .await
    .map_err(|error| classify(&error))?;
    if accepted {
        Ok(())
    } else {
        Err(DashboardError::Conflict)
    }
}

/// A retained dashboard and its original authorship evidence.
#[derive(Debug)]
pub struct DashboardRevision {
    /// Tenant-local, consecutive number.
    pub revision: u32,
    /// Bounded, versioned definition.
    pub definition: Value,
    /// Actor who created this revision.
    pub actor: fleetiq_domain::ActorId,
    /// Database receipt time in Unix milliseconds.
    pub recorded_at_ms: i64,
}

/// Load a specific revision or the newest draft in the authorized tenant.
///
/// # Errors
/// Returns a storage failure for database or reconstruction errors.
pub async fn read_dashboard(
    pool: &PgPool,
    grant: AuthorizedTenant<fleetiq_access::ReadDashboards>,
    id: &DashboardId,
    revision: Option<u32>,
) -> Result<Option<DashboardRevision>, DashboardError> {
    let row = sqlx::query!(
        r"
        SELECT revision,
            definition,
            actor_id,
            recorded_at_ms
        FROM metadata.dashboard_revisions
        WHERE tenant_id = $1
            AND dashboard_id = $2
            AND ($3::bigint IS NULL
                OR revision = $3)
        ORDER BY revision DESC
        LIMIT 1
        ",
        grant.tenant_id().as_str(),
        id.as_str(),
        revision.map(i64::from)
    )
    .fetch_optional(pool)
    .await
    .map_err(|_| DashboardError::Storage)?;
    row.map(|r| {
        Ok(DashboardRevision {
            revision: u32::try_from(r.revision).map_err(|_| DashboardError::Storage)?,
            definition: r.definition,
            actor: fleetiq_domain::ActorId::new(r.actor_id).map_err(|_| DashboardError::Storage)?,
            recorded_at_ms: r.recorded_at_ms,
        })
    })
    .transpose()
}

fn classify(error: &sqlx::Error) -> DashboardError {
    match error
        .as_database_error()
        .and_then(sqlx::error::DatabaseError::code)
        .as_deref()
    {
        Some("42501") => DashboardError::Denied,
        Some("23514" | "22P05") => DashboardError::Invalid,
        _ => DashboardError::Storage,
    }
}

/// Execute a bounded package operation. PostgreSQL rechecks read access and
/// locks the separate operation-specific grants before discovering any state.
///
/// # Errors
/// Returns a denial, conflict, invalid input or persistence error.
pub async fn dashboard_package(
    pool: &PgPool,
    grant: AuthorizedTenant<fleetiq_access::ReadDashboards>,
    id: &DashboardId,
    command: Value,
) -> Result<Value, DashboardError> {
    sqlx::query_scalar!(
        "SELECT metadata.dashboard_package ($1, $2, $3, $4)",
        grant.tenant_id().as_str(),
        id.as_str(),
        grant.actor_id().as_str(),
        command
    )
    .fetch_one(pool)
    .await
    .map_err(|error| classify(&error))?
    .ok_or(DashboardError::Conflict)
}
