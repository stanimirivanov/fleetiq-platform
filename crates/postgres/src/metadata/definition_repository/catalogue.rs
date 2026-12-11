//! Bounded summary traversal avoids loading child memberships for every version.
use super::{PostgresDefinitionRepository, common::definition_version};
use crate::{
    PostgresRepositoryError,
    error::{classify_database_error, corrupt},
};
use fleetiq_domain::{DefinitionName, TenantId};
use fleetiq_metadata::{
    DefinitionCatalogueQuery, DefinitionCatalogueRepository, DefinitionIdentity, DefinitionKind,
    DefinitionPosition, DefinitionSummary, LookaheadRow, LookaheadRows,
};
impl DefinitionCatalogueRepository for PostgresDefinitionRepository {
    type Error = PostgresRepositoryError;

    /// One checked UNION selects the requested namespace inside one snapshot.
    ///
    /// Constant branch guards and tenant predicates keep each namespace scoped.
    /// The existing tenant/ID/version keys serve ordering and exact-ID filtering.
    /// An outer window supplies native-order predecessors for the bounded batch.
    async fn list_entries(
        &self,
        tenant: &TenantId,
        query: &DefinitionCatalogueQuery,
    ) -> Result<LookaheadRows<DefinitionSummary, DefinitionPosition>, Self::Error> {
        let kind = match query.kind() {
            DefinitionKind::AssetType => "asset_type",
            DefinitionKind::Property => "property",
            DefinitionKind::RelationshipType => "relationship_type",
        };
        let identity = query.identity().map(DefinitionIdentity::as_str);
        let after_id = query.after().map(|p| p.identity().as_str());
        let after_version = query.after().map(|p| i64::from(p.version().get()));
        let fetch_limit = i64::from(query.limit()) + 1;
        let rows = sqlx::query!(
            r#"
            WITH bounded AS (
                SELECT id,
                    version,
                    display_name
                FROM (
                    SELECT type_id AS id,
                        version,
                        display_name
                    FROM metadata.asset_type_definitions
                    WHERE tenant_id = $1
                        AND $2::text = 'asset_type'
                    UNION ALL
                    SELECT property_id AS id,
                        version,
                        display_name
                    FROM metadata.property_definitions
                    WHERE tenant_id = $1
                        AND $2::text = 'property'
                    UNION ALL
                    SELECT relationship_type_id AS id,
                        version,
                        display_name
                    FROM metadata.relationship_type_definitions
                    WHERE tenant_id = $1
                        AND $2::text = 'relationship_type') AS definitions
                WHERE ($3::text IS NULL
                    OR id = $3)
                AND ($4::text IS NULL
                    OR (id,
                        version) > ($4,
                        $5::bigint))
            ORDER BY id ASC,
                version ASC
            LIMIT $6
            ),
            witnessed AS (
                SELECT bounded.*,
                    lag(id, 1, $4) OVER (ORDER BY id, version) AS predecessor_id,
                lag(version, 1, $5) OVER (ORDER BY id, version) AS predecessor_version
            FROM bounded
            )
            SELECT id AS "id!",
                version AS "version!",
                display_name AS "name!",
                predecessor_id,
                predecessor_version,
                (predecessor_id IS NULL
                    OR (predecessor_id,
                        predecessor_version) < (id,
                        version)) AS "advances!"
            FROM witnessed
            ORDER BY id,
                version
            "#,
            tenant.as_str(),
            kind,
            identity,
            after_id,
            after_version,
            fetch_limit
        )
        .fetch_all(&self.pool)
        .await
        .map_err(classify_database_error)?;
        let entries = rows
            .into_iter()
            .map(|row| {
                let position = definition_position(query.kind(), row.id, row.version)?;
                let predecessor = definition_predecessor(
                    query.kind(),
                    row.predecessor_id,
                    row.predecessor_version,
                )?;
                let name = DefinitionName::new(row.name)
                    .map_err(|e| corrupt("metadata.definition.display_name", e))?;
                Ok(LookaheadRow::new(
                    DefinitionSummary::new(position, name),
                    predecessor,
                    row.advances,
                ))
            })
            .collect::<Result<Vec<_>, PostgresRepositoryError>>()?;
        Ok(LookaheadRows::in_storage_order(entries))
    }
}

fn definition_predecessor(
    kind: DefinitionKind,
    id: Option<String>,
    version: Option<i64>,
) -> Result<Option<DefinitionPosition>, PostgresRepositoryError> {
    match (id, version) {
        (None, None) => Ok(None),
        (Some(id), Some(version)) => definition_position(kind, id, version).map(Some),
        _ => Err(corrupt(
            "metadata.definition.predecessor",
            "partial catalogue key",
        )),
    }
}

fn definition_position(
    kind: DefinitionKind,
    id: String,
    version: i64,
) -> Result<DefinitionPosition, PostgresRepositoryError> {
    let identity = DefinitionIdentity::new(kind, id)
        .map_err(|error| corrupt("metadata.definition.id", error))?;
    let version = definition_version("metadata.definition.version", version)?;
    Ok(DefinitionPosition::new(identity, version))
}
