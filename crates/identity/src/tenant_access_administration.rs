use std::{error::Error, fmt, future::Future};

use fleetiq_domain::{ActorId, TenantAccessChangeId, TenantId, UnixTimeMillis};

use crate::recorded_time::RecordedTime;
use crate::{AuthorizedTenant, ManageAccess, TenantAction};

/// Requested mutation of one exact tenant action grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TenantAccessChangeKind {
    /// Ensure that the exact grant exists.
    Grant,
    /// Ensure that the exact grant does not exist.
    Revoke,
}

/// Trusted input for one idempotent access administration command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TenantAccessChangeRequest {
    change_id: TenantAccessChangeId,
    target_actor_id: ActorId,
    action: TenantAction,
    kind: TenantAccessChangeKind,
    recorded_at: RecordedTime,
}

impl TenantAccessChangeRequest {
    /// Creates a request whose host-assigned time is part of the command content.
    ///
    /// Use [`Self::for_delivery`] when the host assigns a fresh receipt time on
    /// each delivery and a retry must retain the first durable receipt time.
    pub const fn new(
        change_id: TenantAccessChangeId,
        target_actor_id: ActorId,
        action: TenantAction,
        kind: TenantAccessChangeKind,
        recorded_at: UnixTimeMillis,
    ) -> Self {
        Self {
            change_id,
            target_actor_id,
            action,
            kind,
            recorded_at: RecordedTime::Exact(recorded_at),
        }
    }

    /// Creates a redeliverable command preserving its first durable host receipt.
    ///
    /// Administrator, tenant, target, action, kind and change identity must still
    /// match. The exact-time constructor instead treats time as command content.
    pub const fn for_delivery(
        change_id: TenantAccessChangeId,
        target_actor_id: ActorId,
        action: TenantAction,
        kind: TenantAccessChangeKind,
        recorded_at: UnixTimeMillis,
    ) -> Self {
        Self {
            change_id,
            target_actor_id,
            action,
            kind,
            recorded_at: RecordedTime::FirstReceipt(recorded_at),
        }
    }
}

/// Complete auditable tenant access change assembled after authorization.
///
/// Construction is private to the application service so infrastructure cannot
/// accept a caller-selected administrator or tenant as trusted audit context.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TenantAccessChange {
    change_id: TenantAccessChangeId,
    tenant_id: TenantId,
    administrator_actor_id: ActorId,
    target_actor_id: ActorId,
    action: TenantAction,
    kind: TenantAccessChangeKind,
    recorded_at: RecordedTime,
}

impl TenantAccessChange {
    /// Returns the tenant-scoped idempotency and audit identity.
    pub const fn change_id(&self) -> &TenantAccessChangeId {
        &self.change_id
    }

    /// Returns the tenant whose policy is changed.
    pub const fn tenant_id(&self) -> &TenantId {
        &self.tenant_id
    }

    /// Returns the authenticated actor that authorized the change.
    pub const fn administrator_actor_id(&self) -> &ActorId {
        &self.administrator_actor_id
    }

    /// Returns the actor whose grant is changed.
    pub const fn target_actor_id(&self) -> &ActorId {
        &self.target_actor_id
    }

    /// Returns the exact action being granted or revoked.
    pub const fn action(&self) -> TenantAction {
        self.action
    }

    /// Returns whether the command grants or revokes access.
    pub const fn kind(&self) -> TenantAccessChangeKind {
        self.kind
    }

    /// Returns proposed host time; redeliveries retain the stored first receipt.
    pub const fn recorded_at(&self) -> UnixTimeMillis {
        self.recorded_at.value()
    }

    /// Checks stored time under the explicit retry policy.
    ///
    /// Persistence must also compare every identity and business field.
    ///
    /// # Examples
    ///
    /// When the other command fields match, an exact retry matches its original
    /// time. A delivery retry can propose a later receipt time while retaining
    /// the first durable receipt in the repository.
    ///
    /// ```
    /// # use std::convert::Infallible;
    /// use std::future::{Future, ready};
    /// # use fleetiq_access::{
    /// #     AccessDecision, ActorIdentityResolver, AuthorizedTenant, CallerAuthenticationService,
    /// #     ExternalIdentityAuthenticator, ManageAccess, TenantAccessPolicy, TenantAccessRequest,
    /// #     TenantAuthorizationService,
    /// # };
    /// use fleetiq_access::TenantAction;
    /// # use fleetiq_domain::{
    /// #     ExternalIdentity, ExternalIdentitySubject, IdentityAuthorityId, TenantId,
    /// # };
    /// use fleetiq_domain::{ActorId, TenantAccessChangeId, UnixTimeMillis};
    /// use fleetiq_identity::{
    ///     TenantAccessAdministration, TenantAccessAdministrationRepository, TenantAccessChange,
    ///     TenantAccessChangeEffect, TenantAccessChangeKind, TenantAccessChangeOutcome,
    ///     TenantAccessChangeRequest,
    /// };
    /// #
    /// # struct TestAuthenticator(ExternalIdentity);
    /// # impl ExternalIdentityAuthenticator for TestAuthenticator {
    /// #     type Credential = ();
    /// #     type Error = Infallible;
    /// #     fn authenticate(
    /// #         &self, _: &(),
    /// #     ) -> impl Future<Output = Result<Option<ExternalIdentity>, Infallible>> + Send {
    /// #         ready(Ok(Some(self.0.clone())))
    /// #     }
    /// # }
    /// # struct TestResolver(ExternalIdentity, ActorId);
    /// # impl ActorIdentityResolver for TestResolver {
    /// #     type Error = Infallible;
    /// #     fn resolve(
    /// #         &self, identity: &ExternalIdentity,
    /// #     ) -> impl Future<Output = Result<Option<ActorId>, Infallible>> + Send {
    /// #         ready(Ok((identity == &self.0).then(|| self.1.clone())))
    /// #     }
    /// # }
    /// # struct TestPolicy;
    /// # impl TenantAccessPolicy for TestPolicy {
    /// #     type Error = Infallible;
    /// #     fn evaluate(
    /// #         &self, request: &TenantAccessRequest,
    /// #     ) -> impl Future<Output = Result<AccessDecision, Infallible>> + Send {
    /// #         assert_eq!(request.action(), TenantAction::ManageAccess);
    /// #         ready(Ok(AccessDecision::Allow))
    /// #     }
    /// # }
    /// # async fn authorize() -> Result<AuthorizedTenant<ManageAccess>, Box<dyn std::error::Error>> {
    /// #     let identity = ExternalIdentity::new(IdentityAuthorityId::new("authority")?,
    /// #         ExternalIdentitySubject::new("registered-admin")?);
    /// #     let actor = CallerAuthenticationService::new(
    /// #         TestAuthenticator(identity.clone()), TestResolver(identity, ActorId::new("admin")?),
    /// #     ).authenticate(&()).await?;
    /// #     Ok(TenantAuthorizationService::new(TestPolicy)
    /// #         .authorize::<ManageAccess>(actor, TenantId::new("tenant")?).await?)
    /// # }
    ///
    /// // The other command fields already match the stored receipt in this example.
    /// struct StoredReceipt(TenantAccessChangeId, UnixTimeMillis);
    ///
    /// impl TenantAccessAdministrationRepository for StoredReceipt {
    ///     type Error = std::io::Error;
    ///
    ///     fn apply<'a>(
    ///         &'a self,
    ///         change: &'a TenantAccessChange,
    ///     ) -> impl Future<Output = Result<TenantAccessChangeOutcome, Self::Error>> + Send + 'a {
    ///         assert_eq!(change.change_id(), &self.0);
    ///         ready(if change.accepts_recorded_at(self.1) {
    ///             Ok(TenantAccessChangeOutcome::AlreadyRecorded(
    ///                 TenantAccessChangeEffect::StateChanged,
    ///             ))
    ///         } else {
    ///             Err(std::io::Error::other("command time differs from the stored time"))
    ///         })
    ///     }
    /// }
    ///
    /// # #[tokio::main(flavor = "current_thread")]
    /// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let first_receipt = UnixTimeMillis::new(100);
    /// let later_receipt = UnixTimeMillis::new(200);
    /// let target = ActorId::new("operator")?;
    /// let action = TenantAction::ReadTelemetry;
    /// let kind = TenantAccessChangeKind::Grant;
    /// let already_recorded =
    ///     TenantAccessChangeOutcome::AlreadyRecorded(TenantAccessChangeEffect::StateChanged);
    ///
    /// // This command was recorded with its timestamp as part of the command content.
    /// let exact_id = TenantAccessChangeId::new("exact-grant")?;
    /// let exact_service =
    ///     TenantAccessAdministration::new(StoredReceipt(exact_id.clone(), first_receipt));
    /// let exact_retry = TenantAccessChangeRequest::new(
    ///     exact_id.clone(), target.clone(), action, kind, first_receipt,
    /// );
    /// assert_eq!(
    ///     exact_service.apply(authorize().await?, exact_retry).await?,
    ///     already_recorded,
    /// );
    ///
    /// let changed_time = TenantAccessChangeRequest::new(
    ///     exact_id, target.clone(), action, kind, later_receipt,
    /// );
    /// assert!(exact_service.apply(authorize().await?, changed_time).await.is_err());
    ///
    /// // A separate redeliverable command was recorded on its first delivery.
    /// let delivery_id = TenantAccessChangeId::new("delivery-grant")?;
    /// let delivery_service =
    ///     TenantAccessAdministration::new(StoredReceipt(delivery_id.clone(), first_receipt));
    /// let delivery_retry = TenantAccessChangeRequest::for_delivery(
    ///     delivery_id, target, action, kind, later_receipt,
    /// );
    /// assert_eq!(
    ///     delivery_service.apply(authorize().await?, delivery_retry).await?,
    ///     already_recorded,
    /// );
    /// # Ok(())
    /// # }
    /// ```
    pub fn accepts_recorded_at(&self, stored: UnixTimeMillis) -> bool {
        self.recorded_at.accepts(stored)
    }
}

/// Whether a recorded command changed current grant state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TenantAccessChangeEffect {
    /// The current grant state changed.
    StateChanged,
    /// The requested state already held, so only the audit command was recorded.
    NoStateChange,
}

/// Durable disposition of an idempotent access administration command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TenantAccessChangeOutcome {
    /// This call durably recorded the command and its effect.
    Recorded(TenantAccessChangeEffect),
    /// An exact earlier command already recorded the same effect.
    AlreadyRecorded(TenantAccessChangeEffect),
}

/// Persistence boundary for atomic grant mutation and append-only audit.
pub trait TenantAccessAdministrationRepository: Send + Sync {
    /// Storage, invariant, or command-identity collision failure.
    type Error: Error + Send + Sync + 'static;

    /// Applies current grant state and records its audit command atomically.
    ///
    /// Exact retries return [`TenantAccessChangeOutcome::AlreadyRecorded`].
    /// Reusing a change identity for different content is an error. Delivery retries
    /// retain first committed time; exact commands also compare their timestamps.
    ///
    /// # Errors
    ///
    /// Returns the implementation error when the complete command cannot be
    /// durably resolved. No grant mutation may commit without its audit record.
    fn apply<'a>(
        &'a self,
        change: &'a TenantAccessChange,
    ) -> impl Future<Output = Result<TenantAccessChangeOutcome, Self::Error>> + Send + 'a;
}

/// Applies authorized tenant grant changes through an auditable repository.
#[derive(Clone, Debug)]
pub struct TenantAccessAdministration<R> {
    repository: R,
}

impl<R> TenantAccessAdministration<R> {
    /// Creates the administration service using the supplied repository.
    pub const fn new(repository: R) -> Self {
        Self { repository }
    }
}

impl<R> TenantAccessAdministration<R>
where
    R: TenantAccessAdministrationRepository,
{
    /// Applies one access change using exact `ManageAccess` authorization.
    ///
    /// The authorization evidence is consumed so it cannot be reused for a
    /// second administration command. Tenant and administrator identity are
    /// derived from that evidence rather than caller-provided request fields.
    ///
    /// Evidence for reading metadata cannot authorize a grant change.
    ///
    /// ```compile_fail,E0308
    /// use fleetiq_access::{AuthorizedTenant, ReadMetadata};
    /// use fleetiq_identity::{
    ///     TenantAccessAdministration, TenantAccessAdministrationRepository, TenantAccessChangeRequest,
    /// };
    ///
    /// async fn apply_change<R: TenantAccessAdministrationRepository>(
    ///     service: &TenantAccessAdministration<R>,
    ///     evidence: AuthorizedTenant<ReadMetadata>,
    ///     request: TenantAccessChangeRequest,
    /// ) {
    ///     let _outcome = service.apply(evidence, request).await;
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Wraps the repository error when the atomic mutation and audit operation fails.
    pub async fn apply(
        &self,
        authorization: AuthorizedTenant<ManageAccess>,
        request: TenantAccessChangeRequest,
    ) -> Result<TenantAccessChangeOutcome, TenantAccessAdministrationError<R::Error>> {
        let change = TenantAccessChange {
            change_id: request.change_id,
            tenant_id: authorization.tenant_id().clone(),
            administrator_actor_id: authorization.actor_id().clone(),
            target_actor_id: request.target_actor_id,
            action: request.action,
            kind: request.kind,
            recorded_at: request.recorded_at,
        };

        self.repository
            .apply(&change)
            .await
            .map_err(TenantAccessAdministrationError::Repository)
    }
}

/// Failure to apply an authorized tenant access administration command.
#[derive(Debug)]
pub enum TenantAccessAdministrationError<E> {
    /// The atomic persistence operation failed.
    Repository(E),
}

impl<E> fmt::Display for TenantAccessAdministrationError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Repository(_) => {
                formatter.write_str("tenant access administration could not be persisted")
            }
        }
    }
}

impl<E> Error for TenantAccessAdministrationError<E>
where
    E: Error + 'static,
{
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Repository(error) => Some(error),
        }
    }
}
