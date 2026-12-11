use std::future::Future;

use crate::error::{PostgresRepositoryError, classify_database_error, corrupt};
use fleetiq_domain::{
    Asset, AssetId, AssetName, AssetTypeId, AssetTypeRef, DefinitionVersion, ExternalIdentifier,
    ExternalIdentifierAuthority, ExternalIdentifierKind, ExternalIdentifierValue, TenantId,
};
use fleetiq_metadata::{
    AssetCatalogueEntry, AssetPageQuery, AssetRepository, LookaheadRow, LookaheadRows,
};
use sqlx::PgPool;

/// PostgreSQL implementation of the application-owned asset repository port.
#[derive(Clone, Debug)]
pub struct PostgresAssetRepository {
    pool: PgPool,
}

impl PostgresAssetRepository {
    /// Constructs an asset repository using an existing connection pool.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Inserts an asset aggregate in one atomic database statement.
    ///
    /// The data-modifying common table expression inserts the asset first and
    /// feeds its identity into one set-based insert for all external
    /// identifiers. Parallel arrays are expanded with `UNNEST`, eliminating a
    /// database round trip per identifier. Empty arrays still insert the asset
    /// and naturally produce no identifier rows. Canonical identifier order
    /// also gives concurrent multi-identifier claims the same unique-lock order.
    pub(super) async fn insert_on(
        executor: impl sqlx::PgExecutor<'_>,
        asset: &Asset,
    ) -> Result<(), PostgresRepositoryError> {
        let tenant_id = asset.tenant_id().as_str();
        let asset_id = asset.id().as_str();
        let type_id = asset.asset_type().id().as_str();
        let type_version = i64::from(asset.asset_type().version().get());
        let name = asset.name().as_str();
        let mut identifiers: Vec<_> = asset.external_identifiers().iter().collect();
        identifiers.sort_unstable();
        let kinds: Vec<_> = identifiers
            .iter()
            .map(|identifier| identifier.kind().as_str())
            .collect();
        let authorities: Vec<_> = identifiers
            .iter()
            .map(|identifier| identifier.authority().map(AsRef::as_ref))
            .collect();
        let values: Vec<_> = identifiers
            .iter()
            .map(|identifier| identifier.value().as_str())
            .collect();

        sqlx::query!(
            r"
            WITH inserted_asset AS (
                INSERT INTO metadata.assets (
                    tenant_id,
                    asset_id,
                    type_id,
                    type_version,
                    display_name)
                VALUES (
                    $1,
                    $2,
                    $3,
                    $4,
                    $5)
            RETURNING tenant_id,
                asset_id)
            INSERT INTO metadata.asset_external_identifiers (
                tenant_id,
                asset_id,
                identifier_kind,
                authority,
                identifier_value)
            SELECT inserted_asset.tenant_id,
                inserted_asset.asset_id,
                identifier.identifier_kind,
                identifier.authority,
                identifier.identifier_value
            FROM inserted_asset
                CROSS JOIN UNNEST($6::text[], $7::text[], $8::text[]) AS identifier (identifier_kind,
                    authority,
                    identifier_value)
            ",
            tenant_id,
            asset_id,
            type_id,
            type_version,
            name,
            &kinds as &[&str],
            &authorities as &[Option<&str>],
            &values as &[&str]
        )
        .execute(executor)
        .await
        .map_err(classify_database_error)?;

        Ok(())
    }

    /// Reconstructs an asset aggregate with two deliberately separate reads.
    ///
    /// Reading the parent first distinguishes an absent asset without decoding
    /// an aggregated child column. The second query uses the child-table index
    /// and preserves compile-time column checking for every identifier field.
    async fn find_asset(
        &self,
        tenant_id: &TenantId,
        asset_id: &AssetId,
    ) -> Result<Option<Asset>, PostgresRepositoryError> {
        let tenant_id = tenant_id.as_str();
        let asset_id = asset_id.as_str();
        let row = sqlx::query_as!(
            AssetRow,
            r"
            SELECT tenant_id,
                asset_id,
                type_id,
                type_version,
                display_name
            FROM metadata.assets
            WHERE tenant_id = $1
                AND asset_id = $2
            ",
            tenant_id,
            asset_id
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(classify_database_error)?;

        let Some(row) = row else {
            return Ok(None);
        };

        let identifier_rows = sqlx::query_as!(
            ExternalIdentifierRow,
            r"
            SELECT identifier_kind,
                authority,
                identifier_value
            FROM metadata.asset_external_identifiers
            WHERE tenant_id = $1
                AND asset_id = $2
            ORDER BY identifier_kind,
                authority NULLS FIRST,
                identifier_value
            ",
            tenant_id,
            asset_id
        )
        .fetch_all(&self.pool)
        .await
        .map_err(classify_database_error)?;

        row.into_domain(identifier_rows).map(Some)
    }

    /// Reads at most one lookahead row beyond the requested asset summaries.
    ///
    /// The bounded inner seek retains the asset index and existing collation.
    /// The outer window records adjacent keys in that same storage order.
    async fn list_asset_rows(
        &self,
        tenant_id: &TenantId,
        query: &AssetPageQuery,
    ) -> Result<LookaheadRows<AssetCatalogueEntry, AssetId>, PostgresRepositoryError> {
        let rows = sqlx::query!(
            r#"
            WITH bounded AS (
                SELECT tenant_id,
                    asset_id,
                    type_id,
                    type_version,
                    display_name
                FROM metadata.assets
                WHERE tenant_id = $1
                    AND ($2::text IS NULL
                        OR asset_id > $2)
                ORDER BY asset_id
                LIMIT $3
            ),
            witnessed AS (
                SELECT bounded.*,
                    lag(asset_id, 1, $2) OVER (ORDER BY asset_id) AS predecessor
            FROM bounded
            )
            SELECT witnessed.*,
                (predecessor IS NULL
                    OR predecessor < asset_id) AS "advances!"
            FROM witnessed
            ORDER BY asset_id
            "#,
            tenant_id.as_str(),
            query.after().map(AssetId::as_str),
            i64::from(query.limit()) + 1
        )
        .fetch_all(&self.pool)
        .await
        .map_err(classify_database_error)?;

        let rows = rows
            .into_iter()
            .map(|row| {
                let predecessor = row
                    .predecessor
                    .map(AssetId::new)
                    .transpose()
                    .map_err(|error| corrupt("assets.asset_id", error))?;
                let entry = AssetRow {
                    tenant_id: row.tenant_id,
                    asset_id: row.asset_id,
                    type_id: row.type_id,
                    type_version: row.type_version,
                    display_name: row.display_name,
                }
                .into_catalogue_entry()?;
                Ok(LookaheadRow::new(entry, predecessor, row.advances))
            })
            .collect::<Result<Vec<_>, PostgresRepositoryError>>()?;
        Ok(LookaheadRows::in_storage_order(rows))
    }
}

impl AssetRepository for PostgresAssetRepository {
    type Error = PostgresRepositoryError;

    fn insert<'a>(
        &'a self,
        asset: &'a Asset,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'a {
        Self::insert_on(&self.pool, asset)
    }

    fn find_by_id<'a>(
        &'a self,
        tenant_id: &'a TenantId,
        asset_id: &'a AssetId,
    ) -> impl Future<Output = Result<Option<Asset>, Self::Error>> + Send + 'a {
        self.find_asset(tenant_id, asset_id)
    }

    fn list_entries<'a>(
        &'a self,
        tenant_id: &'a TenantId,
        query: &'a AssetPageQuery,
    ) -> impl Future<Output = Result<LookaheadRows<AssetCatalogueEntry, AssetId>, Self::Error>> + Send + 'a
    {
        self.list_asset_rows(tenant_id, query)
    }
}

#[derive(Debug)]
pub(super) struct AssetRow {
    pub(super) tenant_id: String,
    pub(super) asset_id: String,
    pub(super) type_id: String,
    pub(super) type_version: i64,
    pub(super) display_name: String,
}

impl AssetRow {
    pub(super) fn into_catalogue_entry(
        self,
    ) -> Result<AssetCatalogueEntry, PostgresRepositoryError> {
        let version = u32::try_from(self.type_version)
            .map_err(|error| corrupt("assets.type_version", error))?;
        Ok(AssetCatalogueEntry::new(
            TenantId::new(self.tenant_id).map_err(|error| corrupt("assets.tenant_id", error))?,
            AssetId::new(self.asset_id).map_err(|error| corrupt("assets.asset_id", error))?,
            AssetName::new(self.display_name)
                .map_err(|error| corrupt("assets.display_name", error))?,
            AssetTypeRef::new(
                AssetTypeId::new(self.type_id).map_err(|error| corrupt("assets.type_id", error))?,
                DefinitionVersion::new(version)
                    .map_err(|error| corrupt("assets.type_version", error))?,
            ),
        ))
    }

    fn into_domain(
        self,
        identifiers: Vec<ExternalIdentifierRow>,
    ) -> Result<Asset, PostgresRepositoryError> {
        let version = u32::try_from(self.type_version)
            .map_err(|error| corrupt("assets.type_version", error))?;
        let tenant_id =
            TenantId::new(self.tenant_id).map_err(|error| corrupt("assets.tenant_id", error))?;
        let id = AssetId::new(self.asset_id).map_err(|error| corrupt("assets.asset_id", error))?;
        let type_reference = AssetTypeRef::new(
            AssetTypeId::new(self.type_id).map_err(|error| corrupt("assets.type_id", error))?,
            DefinitionVersion::new(version)
                .map_err(|error| corrupt("assets.type_version", error))?,
        );
        let name = AssetName::new(self.display_name)
            .map_err(|error| corrupt("assets.display_name", error))?;
        let identifiers = identifiers
            .into_iter()
            .map(ExternalIdentifierRow::into_domain)
            .collect::<Result<Vec<_>, _>>()?;

        Asset::with_external_identifiers(tenant_id, id, type_reference, name, identifiers)
            .map_err(|error| corrupt("asset_external_identifiers", error))
    }
}

#[derive(Debug)]
struct ExternalIdentifierRow {
    identifier_kind: String,
    authority: Option<String>,
    identifier_value: String,
}

impl ExternalIdentifierRow {
    fn into_domain(self) -> Result<ExternalIdentifier, PostgresRepositoryError> {
        Ok(ExternalIdentifier::new(
            ExternalIdentifierKind::new(self.identifier_kind)
                .map_err(|error| corrupt("asset_external_identifiers.identifier_kind", error))?,
            self.authority
                .map(ExternalIdentifierAuthority::new)
                .transpose()
                .map_err(|error| corrupt("asset_external_identifiers.authority", error))?,
            ExternalIdentifierValue::new(self.identifier_value)
                .map_err(|error| corrupt("asset_external_identifiers.identifier_value", error))?,
        ))
    }
}
