//! Single bounded statement reads one original publication without its private input rows.
use super::{
    NumericRequest, PostgresNumericSummaries, RestoreTicket, SummaryFailure, SummaryReceipt, body,
};
use fleetiq_history::summary_read::{NumericSummary, NumericSummaryView};

impl NumericSummaryView for PostgresNumericSummaries {
    async fn read_summary(
        &self,
        request: &NumericRequest,
        pinned: Option<SummaryReceipt>,
    ) -> Result<Option<NumericSummary>, SummaryFailure> {
        let mut tx = self.0.begin().await.map_err(|_| SummaryFailure::Storage)?;
        sqlx::raw_sql(indoc::indoc! { r"
            SET TRANSACTION READ ONLY;

            SET LOCAL statement_timeout = '2s';
            " })
        .execute(&mut *tx)
        .await
        .map_err(|_| SummaryFailure::Storage)?;
        let target = request.target();
        let spec = request.spec();
        let ticket = request.restore();
        let row = sqlx::query!(
            r#"
            SELECT d.series_id,
                d.revision,
                d.observed_at_ms,
                d.body - 'inputs' AS "body!"
            FROM history.numeric_summary_series s
                JOIN history.numeric_summaries d USING (tenant_id, series_id)
            WHERE s.tenant_id = $1
                AND s.asset_id = $2
                AND s.property_id = $3
                AND s.property_version = $4
                AND s.start_ms = $5
                AND s.end_ms = $6
                AND s.width_ms = $7
                AND s.algorithm = 1
                AND s.manifest_id IS NOT DISTINCT FROM $8
                AND s.restore_generation IS NOT DISTINCT FROM $9
                AND d.revision = COALESCE($11::bigint, s.revision)
                AND ($10::bigint IS NULL
                    OR s.series_id = $10)
            "#,
            request.tenant().as_str(),
            target.asset_id().as_str(),
            target.property().id().as_str(),
            i64::from(target.property().version().get()),
            spec.start(),
            spec.end(),
            spec.width(),
            ticket.map(RestoreTicket::manifest),
            ticket.map(RestoreTicket::generation),
            pinned.map(|p| p.series),
            pinned.map(|p| p.revision)
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| SummaryFailure::Storage)?;
        tx.commit().await.map_err(|_| SummaryFailure::Storage)?;
        row.map(|r| {
            body::decode(
                &r.body,
                spec,
                SummaryReceipt {
                    series: r.series_id,
                    revision: r.revision,
                },
                r.observed_at_ms,
            )
        })
        .transpose()
    }
}
