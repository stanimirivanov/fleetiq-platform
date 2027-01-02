//! Authentication and authorization policy for `FleetIQ`.
//!
//! This crate owns the consumer-facing identity-resolution and access-policy
//! ports, the closed action vocabulary, and evidence produced by successful
//! authentication and authorization. Actor-scoped discovery returns advisory
//! current grants, never reusable authority. Evidence has no public constructor;
//! adapters supply trusted identity and current policy decisions.

// The shared fixtures import the same public API in both test targets.
#[cfg(test)]
extern crate self as fleetiq_access;

mod actor_identity_resolver;
mod authorization;
mod caller_authentication;
pub mod delegation;
mod platform_authorization;
mod tenant_discovery;
#[cfg(test)]
mod test_support;
pub use tenant_discovery::{
    DiscoveredTenant, TenantDiscovery, TenantDiscoveryCandidate, TenantDiscoveryError,
    TenantDiscoveryPage, TenantDiscoveryQuery, TenantDiscoveryQueryError,
    TenantDiscoveryRepository,
};

pub use actor_identity_resolver::ActorIdentityResolver;
pub use authorization::{
    AccessDecision, AcknowledgeAlerts, AssignDashboards, AuthorizedTenant, CreateDashboards,
    DistributeDashboards, EditDashboards, InstallDashboards, ManageAccess, ManageAlerts,
    ManageAnalytics, ManageMetadata, ManageOperations, ManageProtocols, PersonalizeDashboards,
    PublishDashboards, ReadAlerts, ReadDashboards, ReadMetadata, ReadOperations, ReadTelemetry,
    ReviewDashboards, TenantAccessPolicy, TenantAccessRequest, TenantAction, TenantActionMarker,
    TenantAuthorizationError, TenantAuthorizationService,
};
pub use caller_authentication::{
    AuthenticatedActor, CallerAuthenticationError, CallerAuthenticationService,
    ExternalIdentityAuthenticator,
};
pub use platform_authorization::{
    AuthorizedPlatform, ManageIdentity, ManagePlatformAccess, ManageTenantLifecycle,
    PlatformAccessPolicy, PlatformAccessRequest, PlatformAction, PlatformActionMarker,
    PlatformAuthorizationError, PlatformAuthorizationService, ProvisionTenant,
};
