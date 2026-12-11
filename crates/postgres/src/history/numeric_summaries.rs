//! Bounded source snapshots and immutable serialized numeric publications.
use super::HistoryRow;
use fleetiq_domain::{PropertyValueKind, UnitId};
use fleetiq_history::restore::RestoreTicket;
use fleetiq_history::{
    StoredPropertyChange,
    downsampling::{NumericRequest, SummaryArchiveDecoder, SummaryFailure, SummaryReceipt},
};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::fmt;

use self::evidence::Coverage;

mod body;
mod evidence;
mod read;

/// Captured source/coverage proof. Fields are sealed; only the trusted decoder consumes its file.
pub struct NumericSnapshot {
    request: NumericRequest,
    rows: Vec<StoredPropertyChange>,
    kind: PropertyValueKind,
    unit: Option<UnitId>,
    observed: i64,
    reservation: i64,
    coverage: Coverage,
}

impl fmt::Debug for NumericSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NumericSnapshot")
            .field("row_count", &self.rows.len())
            .field("kind", &self.kind)
            .field("observed", &self.observed)
            .field(
                "has_file",
                &matches!(self.coverage, Coverage::Restored { .. }),
            )
            .finish_non_exhaustive()
    }
}
/// Trusted producer persistence; construction starts no work.
#[derive(Debug)]
pub struct PostgresNumericSummaries(PgPool);
impl PostgresNumericSummaries {
    /// Uses an already migrated pool, without scheduling or activating policy.
    pub const fn new(pool: PgPool) -> Self {
        Self(pool)
    }
    /// Freezes property context and up to 100 hot interpretations in a read-only
    /// repeatable-read transaction. If the request selects a restore, it captures
    /// that ready generation's file and exact membership together.
    ///
    /// The caller supplies a live tenant reservation of at least 2 MiB and
    /// releases it after use. Publication rechecks admission and uses the
    /// frozen inputs when more evidence arrives.
    ///
    /// # Errors
    ///
    /// Returns explicit admission, coverage, input-limit, numeric-context and storage failures.
    ///
    /// # Examples
    ///
    /// ```
    /// use fleetiq_history::downsampling::{
    ///     NumericRequest, SummaryArchiveDecoder, SummaryFailure, SummaryReceipt,
    /// };
    /// use fleetiq_postgres::PostgresNumericSummaries;
    ///
    /// async fn publish_reserved(
    ///     summaries: &PostgresNumericSummaries,
    ///     request: &NumericRequest,
    ///     reservation: i64,
    ///     decoder: &impl SummaryArchiveDecoder,
    /// ) -> Result<SummaryReceipt, SummaryFailure> {
    ///     let snapshot = summaries.capture(request, reservation).await?;
    ///     summaries.publish(snapshot, decoder).await
    /// }
    /// ```
    pub async fn capture(
        &self,
        request: &NumericRequest,
        reservation: i64,
    ) -> Result<NumericSnapshot, SummaryFailure> {
        let mut tx = self.0.begin().await.map_err(|_| SummaryFailure::Storage)?;
        sqlx::raw_sql(indoc::indoc! { r"
            SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY;

            SET LOCAL statement_timeout = '2s';
            " })
        .execute(&mut *tx)
        .await
        .map_err(|_| SummaryFailure::Storage)?;
        let target = request.target();
        let spec = request.spec();
        let ticket = request.restore();
        let meta = sqlx::query_file!(
            "src/history/numeric_summaries/context.sql",
            request.tenant().as_str(),
            target.asset_id().as_str(),
            target.property().id().as_str(),
            i64::from(target.property().version().get()),
            ticket.map(RestoreTicket::manifest),
            reservation
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| SummaryFailure::Storage)?
        .ok_or(SummaryFailure::Disabled)?;
        if !meta.active {
            return Err(SummaryFailure::Disabled);
        }
        if !meta.target_present {
            return Err(SummaryFailure::InvalidEvidence);
        }
        if !meta.admitted {
            return Err(SummaryFailure::BudgetDenied);
        }
        if meta.missing {
            return Err(SummaryFailure::CoverageUnavailable);
        }
        let kind = body::decode_kind(meta.value_kind.as_deref())?;
        let unit = meta
            .canonical_unit
            .map(UnitId::new)
            .transpose()
            .map_err(|_| SummaryFailure::InvalidEvidence)?;
        let rows = sqlx::query_file_as!(
            HistoryRow,
            "src/history/numeric_summaries/source.sql",
            request.tenant().as_str(),
            target.asset_id().as_str(),
            target.property().id().as_str(),
            i64::from(target.property().version().get()),
            spec.start(),
            spec.end(),
            spec.start(),
            "",
            "",
            "",
            -1_i64,
            "",
            bigdecimal::BigDecimal::from(0),
            "",
            101_i64
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(|_| SummaryFailure::Storage)?;
        if rows.len() > 100 {
            return Err(SummaryFailure::InputLimit);
        }
        if rows
            .iter()
            .any(|r| r.value_kind == "decimal" && r.value_decimal.is_none())
        {
            return Err(SummaryFailure::InputLimit);
        }
        let rows = rows
            .into_iter()
            .map(|r| r.into_domain(request.tenant()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| SummaryFailure::InvalidEvidence)?;
        let coverage = capture_restore(&mut tx, request).await?;
        tx.commit().await.map_err(|_| SummaryFailure::Storage)?;
        Ok(NumericSnapshot {
            request: request.clone(),
            rows,
            kind,
            unit,
            observed: meta.observed,
            reservation,
            coverage,
        })
    }
    /// Publishes the frozen evidence from [`Self::capture`] as an immutable
    /// revision. The trusted decoder must return the complete captured
    /// membership for a selected restore. An exact retry returns the original
    /// receipt, including after a later revision advances the head.
    ///
    /// # Errors
    ///
    /// Returns [`SummaryFailure::InputLimit`] when the original evidence exceeds
    /// the [numeric envelope](fleetiq_history::downsampling::validate_numeric_value)
    /// or the output is too large. Rejects conflicting or missing lineage,
    /// changed admission, stale unpublished evidence, and persistence faults.
    #[expect(
        clippy::too_many_lines,
        reason = "Keep the statements and Rust steps of the database operation together."
    )]
    pub async fn publish<D: SummaryArchiveDecoder>(
        &self,
        snapshot: NumericSnapshot,
        decoder: &D,
    ) -> Result<SummaryReceipt, SummaryFailure> {
        let req = &snapshot.request;
        let samples = evidence::prepare(req, snapshot.rows, snapshot.coverage, decoder)?;
        let body = body::encode(req, snapshot.kind, snapshot.unit.as_ref(), samples)?;
        let ticket = req.restore();
        let mut tx = self.0.begin().await.map_err(|_| SummaryFailure::Storage)?;
        sqlx::raw_sql(indoc::indoc! { r"
            SET TRANSACTION ISOLATION LEVEL READ COMMITTED;

            SET LOCAL statement_timeout = '2s';

            SET LOCAL lock_timeout = '2s';
            " })
        .execute(&mut *tx)
        .await
        .map_err(|_| SummaryFailure::Storage)?;
        let active: bool = sqlx::query_scalar!(
            "SELECT is_active FROM metadata.tenants WHERE tenant_id = $1 FOR UPDATE",
            req.tenant().as_str()
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| SummaryFailure::Storage)?;
        if !active {
            return Err(SummaryFailure::Disabled);
        }
        let live: Option<i64> = sqlx::query_scalar!(
            r"
            SELECT reservation_id
            FROM history.work_reservations
            WHERE tenant_id = $1
                AND reservation_id = $2
                AND reserved_bytes >= 2097152
                AND expires_at > clock_timestamp()
                AND policy_revision = (
                    SELECT max(revision)
                    FROM history.lifecycle_policies
                    WHERE tenant_id = $1)
            FOR UPDATE
            ",
            req.tenant().as_str(),
            snapshot.reservation
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| SummaryFailure::Storage)?;
        if live.is_none() {
            return Err(SummaryFailure::BudgetDenied);
        }
        let target = req.target();
        let spec = req.spec();
        sqlx::query!(
            r"
            INSERT INTO history.numeric_summary_series (
                tenant_id,
                asset_id,
                property_id,
                property_version,
                start_ms,
                end_ms,
                width_ms,
                manifest_id,
                restore_generation)
            VALUES (
                $1,
                $2,
                $3,
                $4,
                $5,
                $6,
                $7,
                $8,
                $9)
            ON CONFLICT ON CONSTRAINT uq_numeric_summary_scope
                DO NOTHING
            ",
            req.tenant().as_str(),
            target.asset_id().as_str(),
            target.property().id().as_str(),
            i64::from(target.property().version().get()),
            spec.start(),
            spec.end(),
            spec.width(),
            ticket.map(RestoreTicket::manifest),
            ticket.map(RestoreTicket::generation)
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| SummaryFailure::Storage)?;
        let head = sqlx::query(indoc::indoc! { r"
            SELECT series_id,
                revision
            FROM history.numeric_summary_series
            WHERE tenant_id = $1
                AND asset_id = $2
                AND property_id = $3
                AND property_version = $4
                AND start_ms = $5
                AND end_ms = $6
                AND width_ms = $7
                AND algorithm = 1
                AND manifest_id IS NOT DISTINCT FROM $8
                AND restore_generation IS NOT DISTINCT FROM $9
            FOR UPDATE
            " })
        .bind(req.tenant().as_str())
        .bind(target.asset_id().as_str())
        .bind(target.property().id().as_str())
        .bind(i64::from(target.property().version().get()))
        .bind(spec.start())
        .bind(spec.end())
        .bind(spec.width())
        .bind(ticket.map(RestoreTicket::manifest))
        .bind(ticket.map(RestoreTicket::generation))
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| SummaryFailure::Storage)?;
        let series: i64 = head
            .try_get("series_id")
            .map_err(|_| SummaryFailure::Storage)?;
        let previous = sqlx::query(indoc::indoc! { r"
            SELECT revision,
                body
            FROM history.numeric_summaries
            WHERE tenant_id = $1
                AND series_id = $2
                AND fingerprint = sha256 (convert_to($3::jsonb::text, 'UTF8'))
            " })
        .bind(req.tenant().as_str())
        .bind(series)
        .bind(&body)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| SummaryFailure::Storage)?;
        if let Some(row) = previous {
            if row
                .try_get::<Value, _>("body")
                .map_err(|_| SummaryFailure::Storage)?
                != body
            {
                return Err(SummaryFailure::InvalidEvidence);
            }
            let receipt = SummaryReceipt {
                series,
                revision: row
                    .try_get("revision")
                    .map_err(|_| SummaryFailure::Storage)?,
            };
            tx.commit().await.map_err(|_| SummaryFailure::Storage)?;
            return Ok(receipt);
        }
        let contains_previous: bool = sqlx::query_scalar!(
            r#"
            SELECT COALESCE((
                    SELECT ($3::jsonb -> 'inputs') @> (body -> 'inputs')
                    FROM history.numeric_summaries
                    WHERE tenant_id = $1
                        AND series_id = $2 ORDER BY revision DESC LIMIT 1), TRUE) AS "contains_previous!"
            "#,
            req.tenant().as_str(),
            series,
            &body
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| SummaryFailure::Storage)?;
        if !contains_previous {
            return Err(SummaryFailure::StaleSnapshot);
        }
        let revision = head
            .try_get::<i64, _>("revision")
            .map_err(|_| SummaryFailure::Storage)?
            .checked_add(1)
            .ok_or(SummaryFailure::Storage)?;
        sqlx::query!(
            r"
            INSERT INTO history.numeric_summaries (
                tenant_id,
                series_id,
                revision,
                observed_at_ms,
                reservation_id,
                body,
                fingerprint)
            VALUES (
                $1,
                $2,
                $3,
                $4,
                $5,
                $6,
                sha256 (
                    convert_to(
                        $6 ::jsonb::text, 'UTF8')))
            ",
            req.tenant().as_str(),
            series,
            revision,
            snapshot.observed,
            snapshot.reservation,
            &body
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| SummaryFailure::Storage)?;
        sqlx::query!(
            "UPDATE history.numeric_summary_series SET revision = $3 WHERE tenant_id = $1 AND series_id = $2",
            req.tenant().as_str(),
            series,
            revision,
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| SummaryFailure::Storage)?;
        tx.commit().await.map_err(|_| SummaryFailure::Storage)?;
        Ok(SummaryReceipt { series, revision })
    }
}

async fn capture_restore(
    tx: &mut Transaction<'_, Postgres>,
    request: &NumericRequest,
) -> Result<Coverage, SummaryFailure> {
    let Some(ticket) = request.restore() else {
        return Ok(Coverage::Hot);
    };
    let state = sqlx::query_file!(
        "src/history/restore/history_snapshot.sql",
        request.tenant().as_str(),
        ticket.manifest(),
        ticket.generation()
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| SummaryFailure::Storage)?
    .ok_or(SummaryFailure::CoverageUnavailable)?;
    if state.state != "restored" {
        return Err(SummaryFailure::CoverageUnavailable);
    }
    let file = state.payload.ok_or(SummaryFailure::CoverageUnavailable)?;
    let members: Vec<Value> = sqlx::query_scalar!(
            r#"
            SELECT jsonb_build_array(message_id, protocol_package_id, protocol_package_version, output_index, binding_id, trunc(binding_revision)::text, event_time_basis) AS "member!"
            FROM history.archive_members
            WHERE tenant_id = $1
                AND job_id = $2
            "#,
        request.tenant().as_str(),
        ticket.manifest()
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| SummaryFailure::Storage)?;
    Ok(Coverage::Restored { file, members })
}
