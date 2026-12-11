//! One transaction publishes winner pointers, pending completion and revision.
use super::PostgresCurrentStateRepository;
use crate::error::{PostgresRepositoryError, classify_database_error, corrupt};
use fleetiq_domain::TenantId;
use fleetiq_projection::{
    AppliedBatchCount, PreparedRebuild, ProjectionMaintenance, ProjectionTick, RebuildError,
};
use sqlx::{
    PgConnection, Postgres,
    pool::PoolConnection,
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
        let connection = self.pool.acquire().await.map_err(classify_database_error)?;
        let mut prepared = PostgresPreparedRebuild(Some(connection));
        sqlx::raw_sql(indoc::indoc! { r"
            BEGIN ISOLATION LEVEL REPEATABLE READ;
            SET LOCAL statement_timeout = '5s';
            " })
        .execute(prepared.connection()?)
        .await
        .map_err(classify_database_error)?;
        sqlx::query_file!("src/projection/rebuild.sql", tenant.as_str())
            .fetch_one(prepared.connection()?)
            .await
            .map_err(classify_database_error)?;
        Ok(prepared)
    }
}

struct PostgresPreparedRebuild(Option<PoolConnection<Postgres>>);

impl PostgresPreparedRebuild {
    fn connection(&mut self) -> Result<&mut PgConnection, PostgresRepositoryError> {
        self.0.as_deref_mut().ok_or_else(|| {
            PostgresRepositoryError::Database(sqlx::Error::Protocol(
                "projection rebuild has no pool lease".into(),
            ))
        })
    }
}

impl Drop for PostgresPreparedRebuild {
    fn drop(&mut self) {
        // Keep the pool slot checked out until settlement or cancellation. A
        // pool return or graceful close can flush an interrupted COMMIT write.
        if let Some(connection) = self.0.take() {
            drop(connection.detach());
        }
    }
}

impl PreparedRebuild for PostgresPreparedRebuild {
    type Error = PostgresRepositoryError;

    async fn commit(mut self) -> Result<(), RebuildError<Self::Error>> {
        sqlx::raw_sql(indoc::indoc! { r"
            COMMIT;
            " })
        .execute(self.connection().map_err(RebuildError::Aborted)?)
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
        // The acknowledgement also drains the response, so normal pool return
        // is safe after success.
        drop(self.0.take());
        Ok(())
    }
}
