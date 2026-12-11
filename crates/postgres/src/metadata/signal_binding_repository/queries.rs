use bigdecimal::BigDecimal;
use fleetiq_domain::{
    AssetId, RecordRevision, SignalBinding, SignalBindingId, SignalSource, TenantId,
};
use fleetiq_metadata::{
    LookaheadRow, LookaheadRows, SignalBindingSnapshotPageQuery, SignalBindingSnapshotQuery,
};

use crate::error::{PostgresRepositoryError, classify_database_error, corrupt};

use super::{PostgresSignalBindingRepository, row::SignalBindingRevisionRow};

impl PostgresSignalBindingRepository {
    /// Reads the latest-known bindings for an existing target asset.
    ///
    /// The existence check follows the established asset-relationship read:
    /// current catalogue existence distinguishes `404` from an empty temporal
    /// snapshot. Candidate discovery must precede latest-known revision
    /// selection so a correction that moves a binding away is not resurrected.
    pub(super) async fn find_target_snapshot_rows(
        &self,
        tenant_id: &TenantId,
        asset_id: &AssetId,
        query: &SignalBindingSnapshotPageQuery,
    ) -> Result<Option<LookaheadRows<SignalBinding, SignalBindingId>>, PostgresRepositoryError>
    {
        let exists = sqlx::query_scalar!(
            r"
            SELECT EXISTS (
                    SELECT 1
                    FROM metadata.assets
                    WHERE tenant_id = $1
                        AND asset_id = $2)
            ",
            tenant_id.as_str(),
            asset_id.as_str()
        )
        .fetch_one(&self.pool)
        .await
        .map_err(classify_database_error)?;
        if !exists.unwrap_or(false) {
            return Ok(None);
        }

        let snapshot = query.snapshot();
        let rows = sqlx::query_as!(
            SignalBindingLookaheadRow,
            r#"
            WITH candidate_bindings AS (
                SELECT DISTINCT binding_id
                FROM metadata.signal_binding_revisions
                WHERE tenant_id = $1
                    AND target_asset_id = $2
                    AND recorded_at_ms <= $4
                    AND ($5::text IS NULL
                        OR binding_id > $5)
            ),
            known_bindings AS (
                SELECT revision.*
                FROM candidate_bindings AS candidate
                    CROSS JOIN LATERAL (
                        SELECT stored_revision.*
                        FROM metadata.signal_binding_revisions AS stored_revision
                        WHERE stored_revision.tenant_id = $1
                            AND stored_revision.binding_id = candidate.binding_id
                            AND stored_revision.recorded_at_ms <= $4
                        ORDER BY stored_revision.revision DESC
                        LIMIT 1) AS revision
            ),
            bounded AS (
                SELECT binding_id,
                    revision,
                    recorded_at_ms,
                    source_device_asset_id,
                    source_endpoint_id,
                    source_signal_id,
                    target_asset_id,
                    target_property_id,
                    target_property_version,
                    effective_start_ms,
                    effective_end_ms
                FROM known_bindings
                WHERE target_asset_id = $2
                    AND effective_start_ms <= $3
                    AND (effective_end_ms IS NULL
                        OR $3 < effective_end_ms)
                ORDER BY binding_id
                LIMIT $6
            ),
            witnessed AS (
                SELECT bounded.*,
                    lag(binding_id, 1, $5) OVER (ORDER BY binding_id) AS predecessor
                FROM bounded
            )
            SELECT witnessed.*,
                (predecessor IS NULL
                    OR predecessor < binding_id) AS "advances!"
            FROM witnessed
            ORDER BY binding_id
            "#,
            tenant_id.as_str(),
            asset_id.as_str(),
            snapshot.effective_at().get(),
            snapshot.known_at().get(),
            query.after().map(SignalBindingId::as_str),
            i64::from(query.limit()) + 1
        )
        .fetch_all(&self.pool)
        .await
        .map_err(classify_database_error)?;
        lookahead_rows(rows, tenant_id).map(Some)
    }

    /// Reads at most `limit + 1` latest-known source attributions in keyset order.
    ///
    /// A source signal has no catalogue identity of its own, so an empty page
    /// is a valid answer even when no binding has ever selected that signal.
    pub(super) async fn find_source_snapshot_rows(
        &self,
        tenant_id: &TenantId,
        source: &SignalSource,
        query: &SignalBindingSnapshotPageQuery,
    ) -> Result<LookaheadRows<SignalBinding, SignalBindingId>, PostgresRepositoryError> {
        let snapshot = query.snapshot();
        let rows = sqlx::query_as!(
            SignalBindingLookaheadRow,
            r#"
            WITH candidate_bindings AS (
                SELECT DISTINCT binding_id
                FROM metadata.signal_binding_revisions
                WHERE tenant_id = $1
                    AND source_device_asset_id = $2
                    AND source_endpoint_id = $3
                    AND source_signal_id = $4
                    AND recorded_at_ms <= $6
                    AND ($7::text IS NULL
                        OR binding_id > $7)
            ),
            known_bindings AS (
                SELECT revision.*
                FROM candidate_bindings AS candidate
                    CROSS JOIN LATERAL (
                        SELECT stored_revision.*
                        FROM metadata.signal_binding_revisions AS stored_revision
                        WHERE stored_revision.tenant_id = $1
                            AND stored_revision.binding_id = candidate.binding_id
                            AND stored_revision.recorded_at_ms <= $6
                        ORDER BY stored_revision.revision DESC
                        LIMIT 1) AS revision
            ),
            bounded AS (
                SELECT binding_id,
                    revision,
                    recorded_at_ms,
                    source_device_asset_id,
                    source_endpoint_id,
                    source_signal_id,
                    target_asset_id,
                    target_property_id,
                    target_property_version,
                    effective_start_ms,
                    effective_end_ms
                FROM known_bindings
                WHERE source_device_asset_id = $2
                    AND source_endpoint_id = $3
                    AND source_signal_id = $4
                    AND effective_start_ms <= $5
                    AND (effective_end_ms IS NULL
                        OR $5 < effective_end_ms)
                ORDER BY binding_id
                LIMIT $8
            ),
            witnessed AS (
                SELECT bounded.*,
                    lag(binding_id, 1, $7) OVER (ORDER BY binding_id) AS predecessor
                FROM bounded
            )
            SELECT witnessed.*,
                (predecessor IS NULL
                    OR predecessor < binding_id) AS "advances!"
            FROM witnessed
            ORDER BY binding_id
            "#,
            tenant_id.as_str(),
            source.device_asset_id().as_str(),
            source.endpoint_id().as_str(),
            source.signal_id().as_str(),
            snapshot.effective_at().get(),
            snapshot.known_at().get(),
            query.after().map(SignalBindingId::as_str),
            i64::from(query.limit()) + 1
        )
        .fetch_all(&self.pool)
        .await
        .map_err(classify_database_error)?;
        lookahead_rows(rows, tenant_id)
    }

    /// Reads and validates one exact immutable binding revision.
    pub(super) async fn find_exact_revision(
        &self,
        tenant_id: &TenantId,
        binding_id: &SignalBindingId,
        revision: RecordRevision,
    ) -> Result<Option<SignalBinding>, PostgresRepositoryError> {
        let revision = BigDecimal::from(revision.get());
        let row = sqlx::query_as!(
            SignalBindingRevisionRow,
            r"
            SELECT binding_id,
                revision,
                recorded_at_ms,
                source_device_asset_id,
                source_endpoint_id,
                source_signal_id,
                target_asset_id,
                target_property_id,
                target_property_version,
                effective_start_ms,
                effective_end_ms
            FROM metadata.signal_binding_revisions
            WHERE tenant_id = $1
                AND binding_id = $2
                AND revision = $3
            ",
            tenant_id.as_str(),
            binding_id.as_str(),
            revision
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(classify_database_error)?;

        row.map(|row| row.into_domain(tenant_id.clone()))
            .transpose()
    }

    /// Resolves attributions from one decoded source at a bitemporal point.
    ///
    /// Candidate discovery precedes latest-known revision selection. The final
    /// source filter removes a binding when a later correction moved it away
    /// from the requested source.
    pub(super) async fn find_source_snapshot(
        &self,
        tenant_id: &TenantId,
        source: &SignalSource,
        query: SignalBindingSnapshotQuery,
    ) -> Result<Vec<SignalBinding>, PostgresRepositoryError> {
        let rows = sqlx::query_as!(
            SignalBindingRevisionRow,
            r"
            WITH candidate_bindings AS (
                SELECT DISTINCT binding_id
                FROM metadata.signal_binding_revisions
                WHERE tenant_id = $1
                    AND source_device_asset_id = $2
                    AND source_endpoint_id = $3
                    AND source_signal_id = $4
                    AND recorded_at_ms <= $6
            ),
            known_bindings AS (
                SELECT revision.*
                FROM candidate_bindings AS candidate
                    CROSS JOIN LATERAL (
                        SELECT stored_revision.*
                        FROM metadata.signal_binding_revisions AS stored_revision
                        WHERE stored_revision.tenant_id = $1
                            AND stored_revision.binding_id = candidate.binding_id
                            AND stored_revision.recorded_at_ms <= $6
                        ORDER BY stored_revision.revision DESC
                        LIMIT 1) AS revision
            )
            SELECT binding_id,
                revision,
                recorded_at_ms,
                source_device_asset_id,
                source_endpoint_id,
                source_signal_id,
                target_asset_id,
                target_property_id,
                target_property_version,
                effective_start_ms,
                effective_end_ms
            FROM known_bindings
            WHERE source_device_asset_id = $2
                AND source_endpoint_id = $3
                AND source_signal_id = $4
                AND effective_start_ms <= $5
                AND (effective_end_ms IS NULL
                    OR $5 < effective_end_ms)
            ORDER BY binding_id
            ",
            tenant_id.as_str(),
            source.device_asset_id().as_str(),
            source.endpoint_id().as_str(),
            source.signal_id().as_str(),
            query.effective_at().get(),
            query.known_at().get()
        )
        .fetch_all(&self.pool)
        .await
        .map_err(classify_database_error)?;

        rows.into_iter()
            .map(|row| row.into_domain(tenant_id.clone()))
            .collect()
    }
}

// The bounded query projects predecessor evidence alongside the revision.
struct SignalBindingLookaheadRow {
    binding_id: String,
    revision: BigDecimal,
    recorded_at_ms: i64,
    source_device_asset_id: String,
    source_endpoint_id: String,
    source_signal_id: String,
    target_asset_id: String,
    target_property_id: String,
    target_property_version: i64,
    effective_start_ms: i64,
    effective_end_ms: Option<i64>,
    predecessor: Option<String>,
    advances: bool,
}

fn lookahead_rows(
    rows: Vec<SignalBindingLookaheadRow>,
    tenant_id: &TenantId,
) -> Result<LookaheadRows<SignalBinding, SignalBindingId>, PostgresRepositoryError> {
    let rows = rows
        .into_iter()
        .map(|row| {
            let predecessor = row
                .predecessor
                .map(SignalBindingId::new)
                .transpose()
                .map_err(|error| corrupt("signal_binding_revisions.binding_id", error))?;
            let entry = SignalBindingRevisionRow {
                binding_id: row.binding_id,
                revision: row.revision,
                recorded_at_ms: row.recorded_at_ms,
                source_device_asset_id: row.source_device_asset_id,
                source_endpoint_id: row.source_endpoint_id,
                source_signal_id: row.source_signal_id,
                target_asset_id: row.target_asset_id,
                target_property_id: row.target_property_id,
                target_property_version: row.target_property_version,
                effective_start_ms: row.effective_start_ms,
                effective_end_ms: row.effective_end_ms,
            }
            .into_domain(tenant_id.clone())?;
            Ok(LookaheadRow::new(entry, predecessor, row.advances))
        })
        .collect::<Result<Vec<_>, PostgresRepositoryError>>()?;
    Ok(LookaheadRows::in_storage_order(rows))
}
