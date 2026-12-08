//! Actor-scoped, advisory tenant discovery; entries are never authorization evidence.

use std::{collections::HashSet, error::Error, fmt, future::Future, num::NonZeroU16};

use crate::{AuthenticatedActor, TenantAction};
use fleetiq_domain::{ActorId, TenantId};

/// Validated bounded discovery request, ordered by ascending tenant identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TenantDiscoveryQuery {
    limit: NonZeroU16,
    after: Option<TenantId>,
}

impl TenantDiscoveryQuery {
    /// Creates a page request with an inclusive limit of 1 through 100.
    ///
    /// The cursor is exclusive and need not identify a currently accessible tenant.
    ///
    /// # Errors
    ///
    /// Returns an error for zero or more than 100 entries.
    pub fn new(limit: u16, after: Option<TenantId>) -> Result<Self, TenantDiscoveryQueryError> {
        let limit = NonZeroU16::new(limit)
            .filter(|value| value.get() <= 100)
            .ok_or(TenantDiscoveryQueryError)?;
        Ok(Self { limit, after })
    }

    /// Returns the maximum number of tenants, excluding the lookahead row.
    pub const fn limit(&self) -> u16 {
        self.limit.get()
    }

    /// Returns the exclusive tenant-identity cursor.
    pub const fn after(&self) -> Option<&TenantId> {
        self.after.as_ref()
    }
}

/// Invalid discovery page size.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TenantDiscoveryQueryError;

impl fmt::Display for TenantDiscoveryQueryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("tenant discovery limit must be between 1 and 100")
    }
}
impl Error for TenantDiscoveryQueryError {}

/// One active tenant and its complete exact grants supplied by the discovery repository.
#[derive(Clone, Debug)]
pub struct TenantDiscoveryCandidate {
    /// Stable tenant identity selected by the repository.
    pub tenant_id: TenantId,
    /// Exact tenant actions granted to the queried actor, in repository order.
    pub actions: Vec<TenantAction>,
}

/// One active tenant and its explicitly granted current actions.
///
/// This is a presentation hint, not reusable authority. No action implies any
/// other action, and platform grants are deliberately excluded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoveredTenant {
    tenant_id: TenantId,
    actions: Vec<TenantAction>,
}

impl DiscoveredTenant {
    /// Returns the stable tenant identity.
    pub const fn tenant_id(&self) -> &TenantId {
        &self.tenant_id
    }
    /// Returns only exact tenant actions currently granted to this actor.
    pub fn actions(&self) -> &[TenantAction] {
        &self.actions
    }
}

/// Bounded current-policy results with one entry per tenant and distinct actions.
///
/// Each page reflects its own policy snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TenantDiscoveryPage {
    tenants: Vec<DiscoveredTenant>,
    next_after: Option<TenantId>,
}
impl TenantDiscoveryPage {
    /// Returns tenants in the repository's ascending stable-identity order.
    pub fn tenants(&self) -> &[DiscoveredTenant] {
        &self.tenants
    }
    /// Returns the last emitted identity only when another tenant exists.
    pub const fn next_after(&self) -> Option<&TenantId> {
        self.next_after.as_ref()
    }
}

/// Read port for the current active actor's active, explicitly granted tenants.
///
/// Implementations must filter inactive actors and tenants and exclude all
/// other actors. A missing or inactive actor produces no candidates. Query
/// failures remain errors, never a successful empty discovery result.
pub trait TenantDiscoveryRepository: Send + Sync {
    /// Storage or reconstruction failure.
    type Error: Error + Send + Sync + 'static;

    /// Loads up to the query limit plus one lookahead tenant in one policy snapshot.
    ///
    /// Returns candidates in ascending tenant identity order, using the same
    /// ordering for the exclusive cursor comparison. Each tenant appears once
    /// with every exact action granted to the actor, in persisted action-name
    /// order.
    ///
    /// # Errors
    ///
    /// Returns an implementation error when policy cannot be read reliably.
    fn find_candidates<'a>(
        &'a self,
        actor: &'a ActorId,
        query: &'a TenantDiscoveryQuery,
    ) -> impl Future<Output = Result<Vec<TenantDiscoveryCandidate>, Self::Error>> + Send + 'a;
}

/// Discovers access for the authenticated caller, without issuing grants.
#[derive(Clone, Debug)]
pub struct TenantDiscovery<R> {
    repository: R,
}
impl<R> TenantDiscovery<R> {
    /// Creates discovery with the consumer-owned read port.
    pub const fn new(repository: R) -> Self {
        Self { repository }
    }
}
impl<R: TenantDiscoveryRepository> TenantDiscovery<R> {
    /// Consumes fresh authentication evidence and discovers only its actor.
    ///
    /// The [repository](TenantDiscoveryRepository::find_candidates) reads one
    /// current-policy snapshot and selects active tenants with exact grants for
    /// the authenticated actor, provided the actor is active. It applies the
    /// exclusive cursor and returns tenants in ascending tenant identity order
    /// with all of the actor's exact grants for each tenant, in persisted
    /// action-name order.
    ///
    /// Every subsequent protected operation must independently reauthorize.
    ///
    /// # Errors
    ///
    /// Repository failures retain their underlying cause. This method rejects a
    /// candidate count above the query limit plus one, repeated tenant
    /// identities, and candidates with empty or repeated actions. These checks
    /// include the lookahead candidate.
    pub async fn find_page(
        &self,
        actor: AuthenticatedActor,
        query: &TenantDiscoveryQuery,
    ) -> Result<TenantDiscoveryPage, TenantDiscoveryError<R::Error>> {
        let mut candidates = self
            .repository
            .find_candidates(actor.actor_id(), query)
            .await
            .map_err(TenantDiscoveryError::Repository)?;
        let limit = usize::from(query.limit());
        if candidates.len() > limit + 1 {
            return Err(TenantDiscoveryError::TooManyCandidates);
        }

        let mut tenant_ids = HashSet::with_capacity(candidates.len());
        let mut actions = HashSet::new();
        for candidate in &candidates {
            if !tenant_ids.insert(&candidate.tenant_id) {
                return Err(TenantDiscoveryError::DuplicateTenant);
            }
            if candidate.actions.is_empty() {
                return Err(TenantDiscoveryError::EmptyActions);
            }
            actions.clear();
            if candidate
                .actions
                .iter()
                .any(|action| !actions.insert(*action))
            {
                return Err(TenantDiscoveryError::DuplicateAction);
            }
        }

        let next_after = if candidates.len() > limit {
            candidates.truncate(limit);
            candidates
                .last()
                .map(|candidate| candidate.tenant_id.clone())
        } else {
            None
        };
        let tenants = candidates
            .into_iter()
            .map(|candidate| DiscoveredTenant {
                tenant_id: candidate.tenant_id,
                actions: candidate.actions,
            })
            .collect();
        Ok(TenantDiscoveryPage {
            tenants,
            next_after,
        })
    }
}

/// Failure to discover a valid page of current tenant grants.
#[derive(Debug)]
pub enum TenantDiscoveryError<E> {
    /// The repository could not read current policy.
    Repository(E),
    /// The repository returned more than the page limit plus one lookahead.
    TooManyCandidates,
    /// A tenant identity appeared more than once among the candidates.
    DuplicateTenant,
    /// A candidate tenant had no granted actions.
    EmptyActions,
    /// A candidate tenant repeated a granted action.
    DuplicateAction,
}

impl<E> fmt::Display for TenantDiscoveryError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Repository(_) => formatter.write_str("tenant discovery policy could not be read"),
            Self::TooManyCandidates => {
                formatter.write_str("tenant discovery returned too many candidates")
            }
            Self::DuplicateTenant => {
                formatter.write_str("tenant discovery returned a duplicate tenant")
            }
            Self::EmptyActions => {
                formatter.write_str("tenant discovery returned a tenant with no actions")
            }
            Self::DuplicateAction => {
                formatter.write_str("tenant discovery returned a duplicate action")
            }
        }
    }
}

impl<E: Error + 'static> Error for TenantDiscoveryError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        if let Self::Repository(error) = self {
            Some(error)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests;
