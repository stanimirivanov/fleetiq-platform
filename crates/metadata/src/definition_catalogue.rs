//! Tenant-scoped version discovery; exact reads retain complete aggregate meaning.
use crate::{
    AuthorizedTenant, DefinitionIdentity, DefinitionKind, DefinitionPosition, InvalidMetadataPage,
    LookaheadRows, ReadMetadata, pagination::KeysetPage,
};
use fleetiq_domain::{DefinitionName, TenantId};
use std::{error::Error, fmt, future::Future};

/// A small reference/name summary; complete content belongs to the exact GET.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DefinitionSummary {
    position: DefinitionPosition,
    name: DefinitionName,
}
impl DefinitionSummary {
    /// Reconstructs a summary from validated persisted values.
    pub const fn new(position: DefinitionPosition, name: DefinitionName) -> Self {
        Self { position, name }
    }
    /// Returns the exact immutable version.
    pub const fn position(&self) -> &DefinitionPosition {
        &self.position
    }
    /// Returns its operator-facing name.
    pub const fn name(&self) -> &DefinitionName {
        &self.name
    }
}

/// Bounded ascending (ID, numeric version) traversal, optionally within one ID.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DefinitionCatalogueQuery {
    kind: DefinitionKind,
    limit: u8,
    identity: Option<DefinitionIdentity>,
    after: Option<DefinitionPosition>,
}
impl DefinitionCatalogueQuery {
    /// Validates page size, cursor namespace and optional exact-ID scope.
    ///
    /// # Examples
    ///
    /// Resume the versions of one property definition after version 2.
    ///
    /// ```
    /// use fleetiq_domain::DefinitionVersion;
    /// use fleetiq_metadata::{
    ///     DefinitionCatalogueQuery, DefinitionIdentity, DefinitionKind, DefinitionPosition,
    /// };
    ///
    /// let kind = DefinitionKind::Property;
    /// let identity = DefinitionIdentity::new(kind, "temperature".into())?;
    /// let after = DefinitionPosition::new(identity.clone(), DefinitionVersion::new(2)?);
    /// let query = DefinitionCatalogueQuery::new(kind, 25, Some(identity.clone()), Some(after))?;
    /// assert_eq!(query.identity(), Some(&identity));
    /// assert_eq!(query.after().map(|position| position.version().get()), Some(2));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Rejects limits outside 1..=100, namespace mismatches or a cursor naming
    /// another identity in a single-definition version catalogue.
    pub fn new(
        kind: DefinitionKind,
        limit: u8,
        identity: Option<DefinitionIdentity>,
        after: Option<DefinitionPosition>,
    ) -> Result<Self, InvalidDefinitionCatalogueQuery> {
        if !(1..=100).contains(&limit)
            || identity.as_ref().is_some_and(|id| id.kind() != kind)
            || after.as_ref().is_some_and(|p| {
                p.identity().kind() != kind
                    || identity.as_ref().is_some_and(|id| id != p.identity())
            })
        {
            return Err(InvalidDefinitionCatalogueQuery);
        }
        Ok(Self {
            kind,
            limit,
            identity,
            after,
        })
    }
    /// Returns the selected namespace.
    pub const fn kind(&self) -> DefinitionKind {
        self.kind
    }
    /// Returns the validated page bound.
    pub const fn limit(&self) -> u8 {
        self.limit
    }
    /// Returns the optional exact-ID filter.
    pub const fn identity(&self) -> Option<&DefinitionIdentity> {
        self.identity.as_ref()
    }
    /// Returns the exclusive value cursor.
    pub const fn after(&self) -> Option<&DefinitionPosition> {
        self.after.as_ref()
    }
}

/// Invalid limit or scope in a definition catalogue request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidDefinitionCatalogueQuery;
impl fmt::Display for InvalidDefinitionCatalogueQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid definition catalogue limit or cursor scope")
    }
}
impl Error for InvalidDefinitionCatalogueQuery {}

/// One bounded catalogue page; continuation is not a cross-request snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DefinitionCataloguePage(KeysetPage<DefinitionSummary, DefinitionPosition>);

impl DefinitionCataloguePage {
    fn from_lookahead(
        query: &DefinitionCatalogueQuery,
        entries: LookaheadRows<DefinitionSummary, DefinitionPosition>,
    ) -> Result<Self, InvalidMetadataPage> {
        KeysetPage::complete(
            query.limit(),
            query.after(),
            entries,
            |entry| {
                let position = entry.position();
                if position.identity().kind() != query.kind()
                    || query.identity().is_some_and(|id| id != position.identity())
                {
                    return Err(InvalidMetadataPage::OutsideDefinitionScope);
                }
                Ok(position)
            },
            |previous, current| {
                (previous.identity().as_str(), previous.version())
                    < (current.identity().as_str(), current.version())
            },
        )
        .map(Self)
    }
    /// Returns summaries in ascending ID and numeric-version order.
    pub fn entries(&self) -> &[DefinitionSummary] {
        self.0.entries()
    }
    /// Returns the continuation when lookahead found more rows.
    pub const fn next(&self) -> Option<&DefinitionPosition> {
        self.0.next()
    }
}

/// Consumer-owned persistence boundary for bounded semantic discovery.
pub trait DefinitionCatalogueRepository: Send + Sync {
    /// Query or domain reconstruction failure.
    type Error: Error + Send + Sync + 'static;
    /// Reads one namespace within exactly one tenant.
    ///
    /// Return at most limit+1 summaries in strictly ascending ID and numeric
    /// version order, starting strictly after the cursor. Missing
    /// identities return an empty vector. Fetch summaries without child
    /// aggregates or per-row queries.
    ///
    /// # Errors
    ///
    /// Returns storage failure when summaries cannot be reconstructed.
    fn list_entries<'a>(
        &'a self,
        tenant: &'a TenantId,
        query: &'a DefinitionCatalogueQuery,
    ) -> impl Future<
        Output = Result<LookaheadRows<DefinitionSummary, DefinitionPosition>, Self::Error>,
    > + Send
    + 'a;
}

/// Coordinates catalogue reads with exact metadata-read authority.
#[derive(Clone, Debug)]
pub struct DefinitionCatalogueService<R> {
    repository: R,
}
impl<R> DefinitionCatalogueService<R> {
    /// Selects the outward query adapter.
    pub const fn new(repository: R) -> Self {
        Self { repository }
    }
}
impl<R: DefinitionCatalogueRepository> DefinitionCatalogueService<R> {
    /// Derives tenant ownership solely from the consumed grant.
    ///
    /// # Errors
    ///
    /// Returns a repository error or reports an invalid batch of lookahead rows.
    pub async fn list_page(
        &self,
        authorization: AuthorizedTenant<ReadMetadata>,
        query: &DefinitionCatalogueQuery,
    ) -> Result<DefinitionCataloguePage, DefinitionCatalogueError<R::Error>> {
        let entries = self
            .repository
            .list_entries(authorization.tenant_id(), query)
            .await
            .map_err(DefinitionCatalogueError::Repository)?;
        DefinitionCataloguePage::from_lookahead(query, entries)
            .map_err(DefinitionCatalogueError::InvalidPage)
    }
}

/// Failure to read an authorized definition catalogue.
#[derive(Debug)]
pub enum DefinitionCatalogueError<E> {
    /// The persistence operation failed.
    Repository(E),
    /// The returned lookahead rows violated the catalogue request.
    InvalidPage(InvalidMetadataPage),
}

impl<E> fmt::Display for DefinitionCatalogueError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Repository(_) => {
                formatter.write_str("definition catalogue repository operation failed")
            }
            Self::InvalidPage(error) => error.fmt(formatter),
        }
    }
}

impl<E: Error + 'static> Error for DefinitionCatalogueError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Repository(error) => Some(error),
            Self::InvalidPage(error) => Some(error),
        }
    }
}

#[cfg(test)]
mod tests;
