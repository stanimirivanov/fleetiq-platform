use std::{error::Error, fmt};

use fleetiq_domain::{Asset, AssetId, TenantId};

use crate::{
    AssetPage, AssetPageQuery, AssetRepository, AuthorizedTenant, InvalidMetadataPage,
    ManageMetadata, ReadMetadata,
};

/// Coordinates authorized operations on tenant-owned assets.
///
/// The service consumes authorization evidence for every operation. Reads
/// derive tenant scope from that evidence, while writes additionally verify
/// that the supplied aggregate belongs to the authorized tenant before
/// invoking persistence.
#[derive(Clone, Debug)]
pub struct AssetApplicationService<R> {
    repository: R,
}

impl<R> AssetApplicationService<R> {
    /// Creates the service using the supplied asset repository.
    pub const fn new(repository: R) -> Self {
        Self { repository }
    }
}

impl<R> AssetApplicationService<R>
where
    R: AssetRepository,
{
    /// Registers one asset using exact `ManageMetadata` authorization.
    ///
    /// Authorization evidence is consumed so it cannot be reused for another
    /// operation. An asset owned by another tenant is rejected before the
    /// repository is called.
    ///
    /// # Errors
    ///
    /// Returns [`AssetApplicationError::TenantMismatch`] when the asset is
    /// outside the authorized tenant, or wraps the repository error when
    /// persistence fails.
    pub async fn register(
        &self,
        authorization: AuthorizedTenant<ManageMetadata>,
        asset: &Asset,
    ) -> Result<(), AssetApplicationError<R::Error>> {
        if authorization.tenant_id() != asset.tenant_id() {
            return Err(AssetApplicationError::TenantMismatch {
                authorized_tenant_id: authorization.tenant_id().clone(),
                asset_tenant_id: asset.tenant_id().clone(),
            });
        }

        self.repository
            .insert(asset)
            .await
            .map_err(AssetApplicationError::Repository)
    }

    /// Finds an asset using exact `ReadMetadata` authorization.
    ///
    /// Tenant scope is derived exclusively from the consumed authorization
    /// evidence. The caller supplies only the asset identity and cannot select
    /// a different tenant for the repository lookup.
    ///
    /// # Errors
    ///
    /// Wraps the repository error when the lookup fails.
    pub async fn find_by_id(
        &self,
        authorization: AuthorizedTenant<ReadMetadata>,
        asset_id: &AssetId,
    ) -> Result<Option<Asset>, AssetApplicationError<R::Error>> {
        self.repository
            .find_by_id(authorization.tenant_id(), asset_id)
            .await
            .map_err(AssetApplicationError::Repository)
    }

    /// Lists one bounded page using only the tenant in `ReadMetadata` evidence.
    ///
    /// # Errors
    ///
    /// Returns a repository error or reports an invalid batch of lookahead rows.
    pub async fn list_page(
        &self,
        authorization: AuthorizedTenant<ReadMetadata>,
        query: &AssetPageQuery,
    ) -> Result<AssetPage, AssetApplicationError<R::Error>> {
        let entries = self
            .repository
            .list_entries(authorization.tenant_id(), query)
            .await
            .map_err(AssetApplicationError::Repository)?;
        AssetPage::from_lookahead(query, entries).map_err(AssetApplicationError::InvalidPage)
    }
}

/// Failure to execute an authorized asset operation.
#[derive(Debug)]
pub enum AssetApplicationError<E> {
    /// The asset aggregate belongs to a tenant other than the authorized one.
    TenantMismatch {
        /// Tenant carried by the authorization evidence.
        authorized_tenant_id: TenantId,
        /// Tenant that owns the rejected asset aggregate.
        asset_tenant_id: TenantId,
    },
    /// The persistence operation failed.
    Repository(E),
    /// The returned lookahead rows violated the catalogue request.
    InvalidPage(InvalidMetadataPage),
}

impl<E> fmt::Display for AssetApplicationError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TenantMismatch { .. } => {
                formatter.write_str("asset is outside the authorized tenant")
            }
            Self::Repository(_) => formatter.write_str("asset repository operation failed"),
            Self::InvalidPage(error) => error.fmt(formatter),
        }
    }
}

impl<E> Error for AssetApplicationError<E>
where
    E: Error + 'static,
{
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Repository(error) => Some(error),
            Self::InvalidPage(error) => Some(error),
            Self::TenantMismatch { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests;
