//! Persisted dashboard definitions, independent of telemetry reads.
use crate::{
    mutation_guard::MutationGuard,
    protected_request::{self, ProtectedRequestError, RequestAuthenticator},
};
use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, Path, State as ExtractState,
        rejection::{JsonRejection, PathRejection},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use fleetiq_access::{
    AuthorizedTenant, CreateDashboards, EditDashboards, TenantActionMarker,
    TenantAuthorizationError, TenantAuthorizationService,
};
use fleetiq_domain::{DashboardId, PropertyDefinitionId, TenantId};
use fleetiq_postgres::{
    DashboardError, DashboardWrite, PostgresTenantAccessPolicy, append_dashboard,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;

struct State<A> {
    authentication: A,
    mutation: MutationGuard,
    auth: TenantAuthorizationService<PostgresTenantAccessPolicy>,
    pool: PgPool,
}
pub(crate) fn router<A: RequestAuthenticator + 'static>(
    pool: PgPool,
    authentication: A,
    mutation: MutationGuard,
) -> Router {
    Router::new()
        .route(
            "/api/v1/tenants/{tenant_id}/dashboards/{dashboard_id}",
            get(read::<A>).fallback(protected_request::resource_method_not_allowed),
        )
        .route(
            "/api/v1/tenants/{tenant_id}/dashboards/{dashboard_id}/revisions/{revision}",
            get(read::<A>)
                .put(save::<A>)
                .fallback(protected_request::resource_method_not_allowed),
        )
        .layer(DefaultBodyLimit::max(32768))
        .route(
            "/api/v1/tenants/{tenant_id}/dashboards/{dashboard_id}/packages",
            axum::routing::post(packages::handle::<A>)
                .fallback(protected_request::resource_method_not_allowed)
                .layer(DefaultBodyLimit::max(131_072)),
        )
        .with_state(Arc::new(State {
            authentication,
            mutation,
            auth: TenantAuthorizationService::new(PostgresTenantAccessPolicy::new(pool.clone())),
            pool,
        }))
}

#[derive(Deserialize)]
struct Address {
    tenant_id: String,
    dashboard_id: String,
    revision: Option<String>,
}
type Route = Result<Path<Address>, PathRejection>;
impl<A: RequestAuthenticator> State<A> {
    async fn authorize<M: TenantActionMarker>(
        &self,
        headers: &HeaderMap,
        path: &Route,
        write: bool,
    ) -> Result<AuthorizedTenant<M>, ProtectedRequestError> {
        let actor = protected_request::authenticate(headers, &self.authentication).await?;
        if write {
            self.mutation.check(headers)?;
        }
        let tenant = path
            .as_ref()
            .ok()
            .and_then(|p| TenantId::new(p.tenant_id.as_str()).ok())
            .ok_or(ProtectedRequestError::Forbidden)?;
        self.auth
            .authorize::<M>(actor, tenant)
            .await
            .map_err(|e| match e {
                TenantAuthorizationError::Denied => ProtectedRequestError::Forbidden,
                TenantAuthorizationError::Policy(_) => ProtectedRequestError::Internal,
            })
    }
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Layout {
    schema_version: u8,
    title: String,
    panels: Vec<Panel>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Panel {
    label: String,
    property_id: String,
    version: u32,
    #[serde(default, skip_serializing_if = "Width::implicit")]
    width: Width,
}
#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase", try_from = "String")]
enum Width {
    #[default]
    #[serde(skip)]
    Implicit,
    Standard,
    Wide,
}
// Derived enum decoding also accepts externally tagged objects. The published
// document permits only strings and reserves omission for legacy panels.
impl TryFrom<String> for Width {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "standard" => Ok(Self::Standard),
            "wide" => Ok(Self::Wide),
            _ => Err("invalid panel width"),
        }
    }
}
impl Width {
    fn implicit(&self) -> bool {
        matches!(self, Self::Implicit)
    }
}
fn text(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.chars().count() <= 128
        && !value.chars().any(char::is_control)
}
impl Layout {
    fn valid(&self) -> bool {
        matches!(self.schema_version, 1 | 2)
            && text(&self.title)
            && (1..=20).contains(&self.panels.len())
            && self.panels.iter().all(|p| {
                p.width.implicit() == (self.schema_version == 1)
                    && text(&p.label)
                    && p.version > 0
                    && !matches!(p.property_id.as_str(), "." | "..")
                    && PropertyDefinitionId::new(p.property_id.as_str()).is_ok()
            })
    }
}
#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Document {
    Base(Base),
    Catalogue(catalogue::Catalogue),
}

mod catalogue;
mod packages;

impl Document {
    fn valid(&self) -> bool {
        match self {
            Self::Base(base) => base.valid(),
            Self::Catalogue(catalogue) => catalogue.valid(),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Base {
    Layout(Layout),
    Template(Template),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Template {
    schema_version: u8,
    title: String,
    root_type: TypeRef,
    component_type: TypeRef,
    roles: Vec<Role>,
    panels: Vec<Requirement>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TypeRef {
    id: String,
    version: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Role {
    id: String,
    version: u32,
    required: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Requirement {
    label: String,
    property_id: String,
    version: u32,
    width: Width,
    kind: String,
    unit: String,
    required: bool,
}

fn reference(id: &str, version: u32) -> bool {
    version > 0 && text(id) && !matches!(id, "." | "..")
}

impl Base {
    fn valid(&self) -> bool {
        match self {
            Self::Layout(layout) => layout.valid(),
            Self::Template(t) => {
                let mut seen = std::collections::BTreeSet::new();
                t.schema_version == 3
                    && text(&t.title)
                    && reference(&t.root_type.id, t.root_type.version)
                    && reference(&t.component_type.id, t.component_type.version)
                    && (1..=8).contains(&t.roles.len())
                    && (1..=20).contains(&t.panels.len())
                    && t.roles.len() * t.panels.len() <= 80
                    && t.roles.iter().any(|r| r.required)
                    && t.roles
                        .iter()
                        .all(|r| reference(&r.id, r.version) && seen.insert(&r.id))
                    && t.panels.iter().all(|p| {
                        text(&p.label)
                            && reference(&p.property_id, p.version)
                            && PropertyDefinitionId::new(p.property_id.as_str()).is_ok()
                            && matches!(p.kind.as_str(), "integer" | "decimal" | "boolean" | "text")
                            && (p.unit.is_empty() || text(&p.unit))
                    })
            }
        }
    }
}

fn key(path: &Route) -> Option<DashboardId> {
    let id = &path.as_ref().ok()?.dashboard_id;
    if matches!(id.as_str(), "." | "..") {
        return None;
    }
    DashboardId::new(id.as_str()).ok()
}
fn number(s: &str) -> Option<u32> {
    if s.starts_with('0') || !s.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}
fn invalid() -> Response {
    protected_request::problem(
        StatusCode::BAD_REQUEST,
        protected_request::BAD_REQUEST,
        "Invalid dashboard request",
    )
}
async fn save<A: RequestAuthenticator>(
    ExtractState(s): ExtractState<Arc<State<A>>>,
    headers: HeaderMap,
    path: Route,
    body: Result<Json<Document>, JsonRejection>,
) -> Result<Response, ProtectedRequestError> {
    let revision = path
        .as_ref()
        .ok()
        .and_then(|p| p.revision.as_deref())
        .and_then(number);
    let grant = if revision == Some(1) {
        DashboardWrite::Create(
            s.authorize::<CreateDashboards>(&headers, &path, true)
                .await?,
        )
    } else {
        DashboardWrite::Edit(s.authorize::<EditDashboards>(&headers, &path, true).await?)
    };
    let (Some(id), Some(revision), Ok(Json(doc))) = (key(&path), revision, body) else {
        return Ok(invalid());
    };
    if !doc.valid() {
        return Ok(invalid());
    }
    let definition = serde_json::to_value(doc).map_err(|_| ProtectedRequestError::Internal)?;
    match append_dashboard(&s.pool, grant, &id, revision, definition).await {
        Ok(()) => Ok(protected_request::no_store(
            Json(json!({"revision":revision})).into_response(),
        )),
        Err(DashboardError::Conflict) => Ok(protected_request::problem(
            StatusCode::CONFLICT,
            "urn:fleetiq:problem:dashboard-conflict",
            "Dashboard revision conflict",
        )),
        Err(DashboardError::Denied) => Err(ProtectedRequestError::Forbidden),
        Err(DashboardError::Invalid) => Ok(invalid()),
        Err(DashboardError::Storage) => Err(ProtectedRequestError::Internal),
    }
}
async fn read<A: RequestAuthenticator>(
    ExtractState(s): ExtractState<Arc<State<A>>>,
    headers: HeaderMap,
    path: Route,
) -> Result<Response, ProtectedRequestError> {
    let grant = s
        .authorize::<fleetiq_access::ReadDashboards>(&headers, &path, false)
        .await?;
    let (Some(id), Ok(Path(address))) = (key(&path), path) else {
        return Ok(invalid());
    };
    let revision = match address.revision.as_deref() {
        None => None,
        Some(value) => {
            let Some(r) = number(value) else {
                return Ok(invalid());
            };
            Some(r)
        }
    };
    let row = fleetiq_postgres::read_dashboard(&s.pool, grant, &id, revision)
        .await
        .map_err(|_| ProtectedRequestError::Internal)?;
    let Some(row) = row else {
        return Ok(protected_request::problem(
            StatusCode::NOT_FOUND,
            protected_request::NOT_FOUND,
            "Dashboard not found",
        ));
    };
    let doc: Document =
        serde_json::from_value(row.definition).map_err(|_| ProtectedRequestError::Internal)?;
    if !doc.valid() {
        return Err(ProtectedRequestError::Internal);
    }
    Ok(protected_request::no_store(Json(json!({"dashboard_id":id.as_str(),"revision":row.revision,"definition":doc,"actor_id":row.actor.as_str(),"recorded_at_ms":row.recorded_at_ms})).into_response()))
}
