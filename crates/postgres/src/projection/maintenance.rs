//! One transaction publishes winner pointers, pending completion and revision.
use super::PostgresCurrentStateRepository;
use crate::error::{PostgresRepositoryError, classify_database_error, corrupt};
use fleetiq_domain::TenantId;
use fleetiq_projection::{
    AppliedBatchCount, PreparedRebuild, ProjectionMaintenance, ProjectionTick, RebuildError,
};
use sqlx::{
    PgConnection,
    postgres::{PgDatabaseError, PgSeverity},
};
impl ProjectionMaintenance for PostgresCurrentStateRepository {
    type Error = PostgresRepositoryError;
    async fn tick(&self) -> Result<ProjectionTick, Self::Error> {
        let mut tx = self.pool.begin().await.map_err(classify_database_error)?;
        sqlx::query!("SET LOCAL statement_timeout = '5s'")
            .execute(&mut *tx)
            .await
            .map_err(classify_database_error)?;
        let row = sqlx::query_file!("src/projection/tick.sql")
            .fetch_optional(&mut *tx)
            .await
            .map_err(classify_database_error)?;
        let outcome = row.map_or(Ok(ProjectionTick::Idle), |row| {
            let count = u16::try_from(row.applied_count)
                .map_err(|e| corrupt("projection.applied_count", e))?;
            let count = AppliedBatchCount::new(count)
                .map_err(|e| corrupt("projection.applied_count", e))?;
            Ok(ProjectionTick::Applied(count))
        })?;
        tx.commit().await.map_err(classify_database_error)?;
        Ok(outcome)
    }
    async fn prepare_rebuild(
        &self,
        tenant: &TenantId,
    ) -> Result<impl PreparedRebuild<Error = Self::Error>, Self::Error> {
        // The operator rebuild owns a dedicated session. A pool return can
        // flush buffered messages, including COMMIT after an interrupted write.
        // Dropping the detached session closes it without flushing those bytes.
        let mut connection = self
            .pool
            .acquire()
            .await
            .map_err(classify_database_error)?
            .detach();
        sqlx::raw_sql(indoc::indoc! { r"
            BEGIN ISOLATION LEVEL REPEATABLE READ;
            SET LOCAL statement_timeout = '5s';
            " })
        .execute(&mut connection)
        .await
        .map_err(classify_database_error)?;
        sqlx::query_file!("src/projection/rebuild.sql", tenant.as_str())
            .fetch_one(&mut connection)
            .await
            .map_err(classify_database_error)?;
        Ok(PostgresPreparedRebuild(connection))
    }
}

struct PostgresPreparedRebuild(PgConnection);

impl PreparedRebuild for PostgresPreparedRebuild {
    type Error = PostgresRepositoryError;

    async fn commit(mut self) -> Result<(), RebuildError<Self::Error>> {
        sqlx::raw_sql(indoc::indoc! { r"
            COMMIT;
            " })
        .execute(&mut self.0)
        .await
        .map_err(|error| {
            // A statement error rejects COMMIT. Connection failures and
            // SQLSTATEs for unknown completion carry no such guarantee.
            let rejected = error
                .as_database_error()
                .and_then(|error| error.try_downcast_ref::<PgDatabaseError>())
                .is_some_and(|error| {
                    error.severity() == PgSeverity::Error
                        && !error.code().starts_with("08")
                        && error.code() != "40003"
                });
            let cause = classify_database_error(error);
            if rejected {
                RebuildError::Aborted(cause)
            } else {
                RebuildError::CommitOutcomeUnknown(cause)
            }
        })?;
        Ok(())
    }
}
