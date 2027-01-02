//! Dedicated record-v1 commissioning. The host authenticates the peer separately.
use crate::{ProtocolArtifact, ProtocolChannelId, ProtocolCompilerError, tcp_custody::RoutePin};
use fleetiq_access::{AuthorizedTenant, ManageProtocols};
use fleetiq_domain::{AssetId, TenantId, UnixTimeMillis};
use fleetiq_protocol_sdk::record_wire::RecordPins;
use fleetiq_telemetry::{ProtocolPackageId, ProtocolPackageRef, ProtocolPackageVersion};
use std::{future::Future, num::NonZeroU32};

/// Trusted device and dedicated listener within a tenant.
#[derive(Clone, Debug)]
pub struct RecordRoute {
    /// Canonical communication device.
    pub device: AssetId,
    /// Host-configured listener.
    pub channel: ProtocolChannelId,
}

/// Loaded content identity. Selection also requires durable admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecordRelease {
    tenant: TenantId,
    pins: RecordPins,
}
impl RecordRelease {
    /// Tenant that owns the immutable release.
    #[must_use]
    pub const fn tenant(&self) -> &TenantId {
        &self.tenant
    }

    /// Host-derived reader profile.
    #[must_use]
    pub const fn pins(&self) -> &RecordPins {
        &self.pins
    }
}

/// Only a successful isolated check produces this evidence.
#[derive(Debug)]
pub struct Review(RecordRelease);
impl Review {
    /// Verified content and execution profile.
    #[must_use]
    pub const fn pins(&self) -> &RecordPins {
        self.0.pins()
    }
}

/// Redacted commissioning failure. No failure grants access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteError {
    /// Inactive, absent, superseded or mismatched evidence.
    Denied,
    /// Failed or uncertain persistence.
    Unavailable,
    /// Isolated worker failure.
    Compiler(ProtocolCompilerError),
}

/// Isolated exact-world validation without invoking guest exports.
pub trait RecordCompiler: Send + Sync {
    /// # Errors
    /// Reject imports, mismatched worlds and unavailable isolation.
    fn validate_record(
        &self,
        artifact: &ProtocolArtifact,
    ) -> impl Future<Output = Result<(), ProtocolCompilerError>> + Send;
}

/// Freshly authorized tenant manager.
pub type Manager = AuthorizedTenant<ManageProtocols>;

/// Persistence boundary for record-only routes.
pub trait RecordRoutes: Send + Sync {
    /// # Errors
    /// Fail if immutable bytes do not match the tenant catalogue.
    fn artifact(
        &self,
        tenant: &TenantId,
        package: &ProtocolPackageRef,
    ) -> impl Future<Output = Result<ProtocolArtifact, RouteError>> + Send;
    /// # Errors
    /// Fail if the review cannot be durably associated with this tenant.
    fn record(
        &self,
        manager: Manager,
        review: &Review,
        time: UnixTimeMillis,
    ) -> impl Future<Output = Result<(), RouteError>> + Send;
    /// # Errors
    /// Fail if the current revision cannot be determined.
    fn current(
        &self,
        manager: Manager,
        route: &RecordRoute,
    ) -> impl Future<Output = Result<u32, RouteError>> + Send;
    /// # Errors
    /// Reject stale revisions, inactive registrations and missing admission.
    fn change(
        &self,
        manager: Manager,
        route: &RecordRoute,
        expected: u32,
        selection: Option<&RecordRelease>,
        time: UnixTimeMillis,
    ) -> impl Future<Output = Result<NonZeroU32, RouteError>> + Send;
    /// # Errors
    /// Reject inactive routes, stale heads and conflicting reservations.
    fn grant(
        &self,
        manager: Manager,
        route: &RecordRoute,
        revision: NonZeroU32,
        device_id: &str,
        time: UnixTimeMillis,
    ) -> impl Future<Output = Result<(), RouteError>> + Send;
    /// # Errors
    /// Require current, exact registration and grant evidence.
    fn resolve(
        &self,
        tenant: &TenantId,
        route: &RecordRoute,
        device_id: &str,
    ) -> impl Future<Output = Result<RoutePin, RouteError>> + Send;
}

/// Composes immutable package storage, isolated review and route management.
#[derive(Debug)]
pub struct RecordCommissioning<R, C> {
    routes: R,
    compiler: C,
}
impl<R: RecordRoutes, C: RecordCompiler> RecordCommissioning<R, C> {
    /// Use one bounded compiler per host.
    pub const fn new(routes: R, compiler: C) -> Self {
        Self { routes, compiler }
    }

    async fn read(
        &self,
        tenant: &TenantId,
        package: &ProtocolPackageRef,
    ) -> Result<(RecordRelease, ProtocolArtifact), RouteError> {
        let artifact = self.routes.artifact(tenant, package).await?;
        let pins = RecordPins::reviewed(
            package.id().as_str().into(),
            package.version().as_str().into(),
            artifact.bytes(),
        );
        Ok((
            RecordRelease {
                tenant: tenant.clone(),
                pins,
            },
            artifact,
        ))
    }

    /// Inspect a stored release without granting execution.
    /// # Errors
    /// Fail for missing or inconsistent content.
    pub async fn load(
        &self,
        manager: Manager,
        package: &ProtocolPackageRef,
    ) -> Result<RecordRelease, RouteError> {
        Ok(self.read(manager.tenant_id(), package).await?.0)
    }

    /// Validate the stored bytes in isolation before recording admission.
    /// # Errors
    /// Compilation and persistence failures never become approvals.
    pub async fn admit(
        &self,
        manager: Manager,
        package: &ProtocolPackageRef,
        time: UnixTimeMillis,
    ) -> Result<RecordRelease, RouteError> {
        let (release, artifact) = self.read(manager.tenant_id(), package).await?;
        self.compiler
            .validate_record(&artifact)
            .await
            .map_err(RouteError::Compiler)?;
        let review = Review(release);
        self.routes.record(manager, &review, time).await?;
        Ok(review.0)
    }

    /// Read the compare-and-swap revision, including disabled heads.
    /// # Errors
    /// Fail if the current revision cannot be determined.
    pub async fn current(&self, manager: Manager, route: &RecordRoute) -> Result<u32, RouteError> {
        self.routes.current(manager, route).await
    }

    /// Append a selection or disable with None. Zero denotes an absent head.
    /// # Errors
    /// Deny foreign releases, stale revisions and unadmitted readers.
    pub async fn change(
        &self,
        manager: Manager,
        route: &RecordRoute,
        expected: u32,
        selection: Option<&RecordRelease>,
        time: UnixTimeMillis,
    ) -> Result<NonZeroU32, RouteError> {
        if selection.is_some_and(|s| &s.tenant != manager.tenant_id()) {
            return Err(RouteError::Denied);
        }
        self.routes
            .change(manager, route, expected, selection, time)
            .await
    }

    /// Bind an exact HELLO identity to this revision.
    /// # Errors
    /// Deny conflicting, malformed or inactive bindings.
    pub async fn grant(
        &self,
        manager: Manager,
        route: &RecordRoute,
        revision: NonZeroU32,
        device_id: &str,
        time: UnixTimeMillis,
    ) -> Result<(), RouteError> {
        validate_id(device_id.as_bytes())?;
        self.routes
            .grant(manager, route, revision, device_id, time)
            .await
    }

    /// Check HELLO against an independently authenticated registration.
    /// The caller still needs a session fence before effects or replies.
    /// # Errors
    /// Deny missing grants, invalid content and stale execution profiles.
    pub async fn authorize(
        &self,
        tenant: &TenantId,
        route: &RecordRoute,
        hello: &[u8],
    ) -> Result<RoutePin, RouteError> {
        Ok(self.authorize_reader(tenant, route, hello).await?.0)
    }

    /// Retain the exact verified component for a commissioned connection.
    /// # Errors
    /// Same authorization and content checks as [`Self::authorize`].
    pub async fn authorize_reader(
        &self,
        tenant: &TenantId,
        route: &RecordRoute,
        hello: &[u8],
    ) -> Result<(RoutePin, ProtocolArtifact), RouteError> {
        let id = validate_id(hello)?;
        let pin = self.routes.resolve(tenant, route, id).await?;
        let package = ProtocolPackageRef::new(
            ProtocolPackageId::new(pin.reader.package_id.clone())
                .map_err(|_| RouteError::Denied)?,
            ProtocolPackageVersion::new(pin.reader.package_version.clone())
                .map_err(|_| RouteError::Denied)?,
        );
        let (release, artifact) = self.read(tenant, &package).await?;
        if pin.channel != route.channel || pin.reader != release.pins {
            return Err(RouteError::Denied);
        }
        Ok((pin, artifact))
    }
}

pub(crate) fn validate_id(bytes: &[u8]) -> Result<&str, RouteError> {
    if !(3..=32).contains(&bytes.len())
        || bytes.starts_with(b"-")
        || !bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'-')
    {
        return Err(RouteError::Denied);
    }
    std::str::from_utf8(bytes).map_err(|_| RouteError::Denied)
}
