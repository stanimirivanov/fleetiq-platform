use std::{error::Error, fmt, future::Future, marker::PhantomData};

use fleetiq_domain::{ActorId, TenantId};

use crate::AuthenticatedActor;

/// Identifies the protected tenant operation for an authorization decision.
///
/// The initial actions form a small access-policy vocabulary. Transport
/// scopes, identity-provider roles, and database grants must be translated to
/// these meanings at an adapter boundary instead of entering use cases
/// directly. The enum is deliberately closed so adding an action makes
/// exhaustive policy adapters review their decision.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TenantAction {
    /// Read tenant-owned asset and semantic metadata.
    ReadMetadata,
    /// Read tenant-owned telemetry history and interpretation provenance.
    ReadTelemetry,
    /// Create or change tenant-owned asset and semantic metadata.
    ManageMetadata,
    /// Manage actors' access to a tenant.
    ManageAccess,
    /// Register and admit tenant-owned executable protocol packages.
    ManageProtocols,
    /// Create calculator configuration revisions and control their scheduling.
    ManageAnalytics,
    /// Read tenant-owned alert rules and alert evidence.
    ReadAlerts,
    /// Configure tenant-owned alert rules and their activation.
    ManageAlerts,
    /// Record operator acknowledgement independently of rule management.
    AcknowledgeAlerts,
    /// Read bounded operational work evidence, independent of business reads.
    ReadOperations,
    /// Retry failed work and pause/resume tenant scheduling, independently of reads.
    ManageOperations,
    /// Read saved dashboard definitions independently of telemetry.
    ReadDashboards,
    /// Create the first revision of a tenant dashboard.
    CreateDashboards,
    /// Append revisions to an existing tenant dashboard.
    EditDashboards,
    /// Review portable definitions and approve independent publisher pins.
    ReviewDashboards,
    /// Publish independently reviewed dashboard revisions.
    PublishDashboards,
    /// Export published dashboard packages.
    DistributeDashboards,
    /// Inspect and install approved dashboard packages.
    InstallDashboards,
    /// Assign or retire installed dashboards on equipment.
    AssignDashboards,
    /// Manage only the caller's panel widths.
    PersonalizeDashboards,
}

/// Read saved dashboard definitions independently of telemetry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReadDashboards;
impl sealed::Sealed for ReadDashboards {}
impl TenantActionMarker for ReadDashboards {
    const ACTION: TenantAction = TenantAction::ReadDashboards;
}

/// Create the first revision of a tenant dashboard.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CreateDashboards;
impl sealed::Sealed for CreateDashboards {}
impl TenantActionMarker for CreateDashboards {
    const ACTION: TenantAction = TenantAction::CreateDashboards;
}

/// Append revisions to an existing tenant dashboard.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EditDashboards;
impl sealed::Sealed for EditDashboards {}
impl TenantActionMarker for EditDashboards {
    const ACTION: TenantAction = TenantAction::EditDashboards;
}

/// Review portable definitions and approve independent publisher pins.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReviewDashboards;
impl sealed::Sealed for ReviewDashboards {}
impl TenantActionMarker for ReviewDashboards {
    const ACTION: TenantAction = TenantAction::ReviewDashboards;
}

/// Publish independently reviewed dashboard revisions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PublishDashboards;
impl sealed::Sealed for PublishDashboards {}
impl TenantActionMarker for PublishDashboards {
    const ACTION: TenantAction = TenantAction::PublishDashboards;
}

/// Export published dashboard packages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DistributeDashboards;
impl sealed::Sealed for DistributeDashboards {}
impl TenantActionMarker for DistributeDashboards {
    const ACTION: TenantAction = TenantAction::DistributeDashboards;
}

/// Inspect and install approved dashboard packages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InstallDashboards;
impl sealed::Sealed for InstallDashboards {}
impl TenantActionMarker for InstallDashboards {
    const ACTION: TenantAction = TenantAction::InstallDashboards;
}

/// Assign or retire installed dashboards on equipment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AssignDashboards;
impl sealed::Sealed for AssignDashboards {}
impl TenantActionMarker for AssignDashboards {
    const ACTION: TenantAction = TenantAction::AssignDashboards;
}

/// Manage only the caller's panel widths.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PersonalizeDashboards;
impl sealed::Sealed for PersonalizeDashboards {}
impl TenantActionMarker for PersonalizeDashboards {
    const ACTION: TenantAction = TenantAction::PersonalizeDashboards;
}

mod sealed {
    pub trait Sealed {}
}

/// A tenant action whose authorization evidence carries its exact action in its type.
///
/// This trait is sealed: callers cannot define an action that bypasses the
/// closed [`TenantAction`] vocabulary or its policy evaluation.
pub trait TenantActionMarker: sealed::Sealed {
    /// Persisted action evaluated by the tenant policy.
    const ACTION: TenantAction;
}

/// Permission to read tenant-owned metadata.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReadMetadata;

impl sealed::Sealed for ReadMetadata {}
impl TenantActionMarker for ReadMetadata {
    const ACTION: TenantAction = TenantAction::ReadMetadata;
}

/// Permission to read telemetry, independent of metadata or protocol management.
///
/// ```compile_fail
/// use fleetiq_access::{AuthorizedTenant, ReadMetadata, ReadTelemetry};
/// fn read_telemetry(_: AuthorizedTenant<ReadTelemetry>) {}
/// fn metadata_is_not_telemetry(grant: AuthorizedTenant<ReadMetadata>) {
///     read_telemetry(grant);
/// }
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReadTelemetry;
impl sealed::Sealed for ReadTelemetry {}
impl TenantActionMarker for ReadTelemetry {
    const ACTION: TenantAction = TenantAction::ReadTelemetry;
}

/// Permission to manage tenant-owned metadata.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ManageMetadata;

impl sealed::Sealed for ManageMetadata {}
impl TenantActionMarker for ManageMetadata {
    const ACTION: TenantAction = TenantAction::ManageMetadata;
}

/// Permission to administer tenant access grants.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ManageAccess;

impl sealed::Sealed for ManageAccess {}
impl TenantActionMarker for ManageAccess {
    const ACTION: TenantAction = TenantAction::ManageAccess;
}

/// Permission to register and admit protocol code, independent of metadata writes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ManageProtocols;
impl sealed::Sealed for ManageProtocols {}
impl TenantActionMarker for ManageProtocols {
    const ACTION: TenantAction = TenantAction::ManageProtocols;
}

/// Permission to configure analytics, independent of metadata/protocol writes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ManageAnalytics;
impl sealed::Sealed for ManageAnalytics {}
impl TenantActionMarker for ManageAnalytics {
    const ACTION: TenantAction = TenantAction::ManageAnalytics;
}

/// Independent authority to read alert configuration and alert records.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReadAlerts;
impl sealed::Sealed for ReadAlerts {}
impl TenantActionMarker for ReadAlerts {
    const ACTION: TenantAction = TenantAction::ReadAlerts;
}
/// Independent authority to configure alert rules; does not imply read access.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ManageAlerts;
impl sealed::Sealed for ManageAlerts {}
impl TenantActionMarker for ManageAlerts {
    const ACTION: TenantAction = TenantAction::ManageAlerts;
}

/// Independent authority to acknowledge an observed alert; implies no reads or rule edits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AcknowledgeAlerts;
impl sealed::Sealed for AcknowledgeAlerts {}
impl TenantActionMarker for AcknowledgeAlerts {
    const ACTION: TenantAction = TenantAction::AcknowledgeAlerts;
}

/// Independent authority to inspect bounded tenant work evidence; implies no recovery.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReadOperations;
impl sealed::Sealed for ReadOperations {}
impl TenantActionMarker for ReadOperations {
    const ACTION: TenantAction = TenantAction::ReadOperations;
}

/// Independent operational recovery authority; does not grant diagnostic reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ManageOperations;
impl sealed::Sealed for ManageOperations {}
impl TenantActionMarker for ManageOperations {
    const ACTION: TenantAction = TenantAction::ManageOperations;
}

/// Describes one actor's attempt to perform an action in a selected tenant.
///
/// The actor must come from a successful authentication boundary. The tenant
/// may originate in request routing and is deliberately not treated as proof
/// that the actor belongs to or may access that tenant.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TenantAccessRequest {
    actor_id: ActorId,
    tenant_id: TenantId,
    action: TenantAction,
}

impl TenantAccessRequest {
    const fn new(actor_id: ActorId, tenant_id: TenantId, action: TenantAction) -> Self {
        Self {
            actor_id,
            tenant_id,
            action,
        }
    }

    /// Returns the authenticated internal actor identity.
    pub const fn actor_id(&self) -> &ActorId {
        &self.actor_id
    }

    /// Returns the tenant selected for the protected operation.
    pub const fn tenant_id(&self) -> &TenantId {
        &self.tenant_id
    }

    /// Returns the protected operation being requested.
    pub const fn action(&self) -> TenantAction {
        self.action
    }
}

/// Result returned by a tenant access policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessDecision {
    /// The exact actor, tenant, and action tuple is permitted now.
    Allow,
    /// No applicable grant permits the exact request.
    Deny,
}

/// Consumer-owned port for evaluating tenant authorization policy.
///
/// Implementations may use persisted memberships, an external policy engine,
/// or another trusted source. They must return [`AccessDecision::Deny`] when no
/// grant matches and must not infer access from authentication, tenant routing,
/// or resource identifiers alone.
pub trait TenantAccessPolicy: Send + Sync {
    /// Failure while loading or evaluating policy.
    type Error: Error + Send + Sync + 'static;

    /// Evaluates the complete request against current policy.
    ///
    /// # Errors
    ///
    /// Returns the implementation error when policy cannot be evaluated. A
    /// missing grant is [`AccessDecision::Deny`], not an error.
    fn evaluate<'a>(
        &'a self,
        request: &'a TenantAccessRequest,
    ) -> impl Future<Output = Result<AccessDecision, Self::Error>> + Send + 'a;
}

/// Evidence that one exact tenant action passed the configured policy.
///
/// Protected services require the marker for their action, making a wrong
/// action impossible to route to a use case. Evidence has no public constructor
/// and must not be persisted, serialized, cached, or reused: authorization is
/// checked against current policy for each operation.
///
/// ```compile_fail
/// use fleetiq_access::{AuthorizedTenant, ManageMetadata, ReadMetadata};
/// fn read_metadata(_: AuthorizedTenant<ReadMetadata>) {}
/// fn wrong_action(grant: AuthorizedTenant<ManageMetadata>) {
///     read_metadata(grant);
/// }
/// ```
///
/// ```compile_fail
/// use fleetiq_access::{AuthorizedTenant, ReadMetadata};
/// let _grant = AuthorizedTenant::<ReadMetadata> {
///     request: todo!(),
///     marker: std::marker::PhantomData,
/// };
/// ```
#[derive(Debug, Eq, PartialEq)]
#[must_use = "an authorization grant must be consumed by the protected operation"]
pub struct AuthorizedTenant<A: TenantActionMarker> {
    request: TenantAccessRequest,
    marker: PhantomData<A>,
}

impl<A: TenantActionMarker> AuthorizedTenant<A> {
    /// Returns the authenticated actor authorized for the operation.
    pub const fn actor_id(&self) -> &ActorId {
        self.request.actor_id()
    }

    /// Returns the tenant in which the operation was authorized.
    pub const fn tenant_id(&self) -> &TenantId {
        self.request.tenant_id()
    }

    /// Returns the exact action authorized by the policy.
    pub const fn action(&self) -> TenantAction {
        A::ACTION
    }
}

/// Authorizes tenant operations through one access-policy boundary.
#[derive(Clone, Debug)]
pub struct TenantAuthorizationService<P> {
    policy: P,
}

impl<P> TenantAuthorizationService<P> {
    /// Creates a service backed by the supplied policy implementation.
    pub const fn new(policy: P) -> Self {
        Self { policy }
    }
}

impl<P> TenantAuthorizationService<P>
where
    P: TenantAccessPolicy,
{
    /// Authorizes one authenticated actor for an exact tenant and typed action.
    ///
    /// Call this for every protected operation. Both explicit policy denial and
    /// policy evaluation failure prevent creation of authorization evidence.
    ///
    /// # Examples
    ///
    /// Authenticate a caller before requesting permission to read tenant
    /// metadata. Supply credential, identity, and policy adapters for the host.
    ///
    /// ```
    /// use fleetiq_access::{
    ///     AuthorizedTenant, CallerAuthenticationService, ReadMetadata, TenantAction,
    ///     TenantAuthorizationService,
    /// };
    /// use fleetiq_domain::TenantId;
    /// # use fleetiq_access::{
    /// #     AccessDecision, ActorIdentityResolver, ExternalIdentityAuthenticator,
    /// #     TenantAccessPolicy, TenantAccessRequest,
    /// # };
    /// # use fleetiq_domain::{ActorId, ExternalIdentity, ExternalIdentitySubject, IdentityAuthorityId};
    /// # use std::{convert::Infallible, future::{Future, ready}};
    /// #
    /// # fn external_identity() -> ExternalIdentity {
    /// #     ExternalIdentity::new(
    /// #         IdentityAuthorityId::new("workforce").unwrap(),
    /// #         ExternalIdentitySubject::new("operator").unwrap(),
    /// #     )
    /// # }
    /// #
    /// # struct CredentialValidator;
    /// # impl ExternalIdentityAuthenticator for CredentialValidator {
    /// #     type Credential = &'static str;
    /// #     type Error = Infallible;
    /// #
    /// #     fn authenticate<'a>(
    /// #         &'a self,
    /// #         credential: &'a Self::Credential,
    /// #     ) -> impl Future<Output = Result<Option<ExternalIdentity>, Self::Error>> + Send + 'a {
    /// #         ready(Ok((*credential == "example-credential").then(external_identity)))
    /// #     }
    /// # }
    /// #
    /// # struct ActorDirectory;
    /// # impl ActorIdentityResolver for ActorDirectory {
    /// #     type Error = Infallible;
    /// #
    /// #     fn resolve<'a>(
    /// #         &'a self,
    /// #         identity: &'a ExternalIdentity,
    /// #     ) -> impl Future<Output = Result<Option<ActorId>, Self::Error>> + Send + 'a {
    /// #         ready(Ok((identity == &external_identity()).then(|| ActorId::new("actor-a").unwrap())))
    /// #     }
    /// # }
    /// #
    /// # struct MetadataPolicy;
    /// # impl TenantAccessPolicy for MetadataPolicy {
    /// #     type Error = Infallible;
    /// #
    /// #     fn evaluate<'a>(
    /// #         &'a self,
    /// #         request: &'a TenantAccessRequest,
    /// #     ) -> impl Future<Output = Result<AccessDecision, Self::Error>> + Send + 'a {
    /// #         let actor_id = ActorId::new("actor-a").expect("valid actor ID");
    /// #         let tenant_id = TenantId::new("tenant-a").expect("valid tenant ID");
    /// #         ready(Ok(if request.actor_id() == &actor_id
    /// #             && request.tenant_id() == &tenant_id
    /// #             && request.action() == TenantAction::ReadMetadata
    /// #         {
    /// #             AccessDecision::Allow
    /// #         } else {
    /// #             AccessDecision::Deny
    /// #         }))
    /// #     }
    /// # }
    /// #
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() {
    /// let authentication = CallerAuthenticationService::new(CredentialValidator, ActorDirectory);
    /// let actor = authentication
    ///     .authenticate(&"example-credential")
    ///     .await
    ///     .expect("registered credential");
    ///
    /// let authorization = TenantAuthorizationService::new(MetadataPolicy);
    /// let tenant = TenantId::new("tenant-a").expect("valid tenant ID");
    /// let grant: AuthorizedTenant<ReadMetadata> = authorization
    ///     .authorize::<ReadMetadata>(actor, tenant)
    ///     .await
    ///     .expect("metadata read grant");
    ///
    /// assert_eq!(grant.actor_id().as_str(), "actor-a");
    /// assert_eq!(grant.tenant_id().as_str(), "tenant-a");
    /// assert_eq!(grant.action(), TenantAction::ReadMetadata);
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`TenantAuthorizationError::Denied`] if policy does not grant
    /// the request, or [`TenantAuthorizationError::Policy`] if policy cannot be
    /// evaluated.
    pub async fn authorize<A: TenantActionMarker>(
        &self,
        actor: AuthenticatedActor,
        tenant_id: TenantId,
    ) -> Result<AuthorizedTenant<A>, TenantAuthorizationError<P::Error>> {
        let request = TenantAccessRequest::new(actor.into_actor_id(), tenant_id, A::ACTION);
        match self.policy.evaluate(&request).await {
            Ok(AccessDecision::Allow) => Ok(AuthorizedTenant {
                request,
                marker: PhantomData,
            }),
            Ok(AccessDecision::Deny) => Err(TenantAuthorizationError::Denied),
            Err(error) => Err(TenantAuthorizationError::Policy(error)),
        }
    }
}

/// Failure to authorize a protected tenant operation.
#[derive(Debug)]
pub enum TenantAuthorizationError<E> {
    /// Current policy does not grant the requested action.
    Denied,
    /// Current policy could not be evaluated and access failed closed.
    Policy(E),
}

impl<E> fmt::Display for TenantAuthorizationError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Denied => formatter.write_str("tenant access denied"),
            Self::Policy(_) => formatter.write_str("tenant access policy could not be evaluated"),
        }
    }
}

impl<E> Error for TenantAuthorizationError<E>
where
    E: Error + 'static,
{
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Denied => None,
            Self::Policy(error) => Some(error),
        }
    }
}

#[cfg(test)]
mod tests;
