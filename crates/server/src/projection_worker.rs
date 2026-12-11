//! Explicit checked-schema projector/rebuild process modes; no HTTP or DDL.
use fleetiq_domain::TenantId;
use fleetiq_postgres::{PostgresCurrentStateRepository, PostgresRepositoryError};
use fleetiq_projection::{PreparedRebuild, ProjectionMaintenance, RebuildError};
use sqlx::postgres::PgPoolOptions;
use std::{error::Error, fmt, time::Duration};
use tokio::time::{Instant, timeout, timeout_at};

const TURN_BUDGET: Duration = Duration::from_secs(8);

/// Runs bounded durable current-state batches until ordinary shutdown.
///
/// # Errors
/// Returns redacted startup errors. Failed turns retry through the durable queue.
/// A turn that loses its commit acknowledgement may already have completed.
pub async fn run_projection_worker() -> Result<(), ProjectionRunError> {
    run(false).await
}
/// Rebuilds the active tenant named by `FLEETIQ_PROJECTION_REBUILD_TENANT` and exits.
///
/// # Errors
/// Returns a redacted configuration or schema failure, known rebuild abort, or
/// unknown commit outcome. For an unknown outcome, wait for the database
/// transaction to settle and then verify the tenant's generation and revision
/// before retrying. This is a trusted operator command.
pub async fn rebuild_current_state() -> Result<(), ProjectionRunError> {
    run(true).await
}
async fn run(rebuild: bool) -> Result<(), ProjectionRunError> {
    let url = std::env::var("DATABASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .ok_or(ProjectionRunError::Configuration)?;
    let tenant = if rebuild {
        Some(
            TenantId::new(
                std::env::var("FLEETIQ_PROJECTION_REBUILD_TENANT")
                    .map_err(|_| ProjectionRunError::Configuration)?,
            )
            .map_err(|_| ProjectionRunError::Configuration)?,
        )
    } else {
        None
    };
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_secs(3))
        .connect(&url)
        .await
        .map_err(ProjectionRunError::Database)?;
    let result = async {
        crate::SchemaMode::Check
            .prepare(&pool)
            .await
            .map_err(ProjectionRunError::Schema)?;
        let repository = PostgresCurrentStateRepository::new(pool.clone());
        if let Some(tenant) = tenant {
            rebuild_before_deadline(&repository, &tenant, Instant::now() + TURN_BUDGET).await?;
            println!("current-state rebuild committed");
            return Ok(());
        }
        let shutdown = crate::runtime::shutdown_signal();
        tokio::pin!(shutdown);
        loop {
            let turn = tokio::select! {
                biased;
                () = &mut shutdown => break,
                result = timeout(TURN_BUDGET, repository.tick()) => result,
            };
            if !matches!(turn, Ok(Ok(_))) {
                eprintln!("current-state projector turn failed; retrying durable work");
            }
            tokio::select! {
                biased;
                () = &mut shutdown => break,
                () = tokio::time::sleep(Duration::from_millis(250)) => {},
            }
        }
        Ok(())
    }
    .await;
    pool.close().await;
    result
}
async fn rebuild_before_deadline(
    repository: &impl ProjectionMaintenance<Error = PostgresRepositoryError>,
    tenant: &TenantId,
    deadline: Instant,
) -> Result<(), ProjectionRunError> {
    let prepared = timeout_at(deadline, repository.prepare_rebuild(tenant))
        .await
        .map_err(|_| ProjectionRunError::Deadline)?
        .map_err(ProjectionRunError::Repository)?;
    timeout_at(deadline, async move {
        // Tokio polls the inner future before checking its timer. Do not start
        // COMMIT if preparation has already consumed the entire budget.
        if Instant::now() >= deadline {
            return Err(ProjectionRunError::Deadline);
        }
        prepared.commit().await.map_err(|error| match error {
            RebuildError::Aborted(cause) => ProjectionRunError::Repository(cause),
            RebuildError::CommitOutcomeUnknown(cause) => {
                ProjectionRunError::CommitOutcomeUnknown(Some(cause))
            }
        })
    })
    .await
    .map_err(|_| ProjectionRunError::CommitOutcomeUnknown(None))?
}

/// Redacted process failure; trusted callers can inspect the original cause.
pub enum ProjectionRunError {
    /// Missing or invalid private runtime configuration.
    Configuration,
    /// Pool connection failed.
    Database(sqlx::Error),
    /// The exact migration inventory is not installed.
    Schema(crate::SchemaPreparationError),
    /// The database failure left the previous generation intact.
    Repository(PostgresRepositoryError),
    /// The deadline elapsed before attempting commit.
    Deadline,
    /// Commit acknowledgement was lost or the deadline elapsed while awaiting it.
    CommitOutcomeUnknown(Option<PostgresRepositoryError>),
}
impl fmt::Display for ProjectionRunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Configuration => "current-state configuration is missing or invalid",
            Self::Database(_) => "current-state database connection failed",
            Self::Schema(_) => "current-state schema check failed",
            Self::Repository(_) => "current-state rebuild aborted",
            Self::Deadline => "current-state rebuild aborted before commit. Deadline elapsed.",
            Self::CommitOutcomeUnknown(_) => {
                "current-state rebuild commit outcome unknown. Wait for the database transaction to settle, then verify generation and revision before retrying."
            }
        })
    }
}
impl fmt::Debug for ProjectionRunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}
impl Error for ProjectionRunError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Database(e) => Some(e),
            Self::Schema(e) => Some(e),
            Self::Repository(e) | Self::CommitOutcomeUnknown(Some(e)) => Some(e),
            Self::Configuration | Self::Deadline | Self::CommitOutcomeUnknown(None) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleetiq_projection::ProjectionTick;
    use std::{
        future::{Future, pending, ready},
        io,
    };
    use tokio::time::sleep;

    const BUDGET: Duration = Duration::from_secs(8);

    struct RebuildFixture {
        prepare_after: Option<Duration>,
        commit: Commit,
    }

    enum Commit {
        ShouldNotStart,
        Wait,
        Rejected,
        LostAcknowledgement,
        Acknowledged,
    }

    impl ProjectionMaintenance for RebuildFixture {
        type Error = PostgresRepositoryError;

        fn tick(&self) -> impl Future<Output = Result<ProjectionTick, Self::Error>> {
            ready(Ok(ProjectionTick::Idle))
        }

        async fn prepare_rebuild(
            &self,
            _tenant: &TenantId,
        ) -> Result<impl PreparedRebuild<Error = Self::Error>, Self::Error> {
            match self.prepare_after {
                Some(delay) => sleep(delay).await,
                None => pending().await,
            }
            Ok(&self.commit)
        }
    }

    impl PreparedRebuild for &Commit {
        type Error = PostgresRepositoryError;

        async fn commit(self) -> Result<(), RebuildError<Self::Error>> {
            match self {
                Commit::ShouldNotStart => panic!("the deadline must prevent COMMIT"),
                Commit::Wait => pending().await,
                Commit::Rejected => Err(RebuildError::Aborted(PostgresRepositoryError::Database(
                    sqlx::Error::Protocol("fixture commit rejection".into()),
                ))),
                Commit::LostAcknowledgement => Err(RebuildError::CommitOutcomeUnknown(
                    PostgresRepositoryError::Database(sqlx::Error::Io(io::Error::other(
                        "fixture connection loss",
                    ))),
                )),
                Commit::Acknowledged => Ok(()),
            }
        }
    }

    async fn attempt(
        prepare_after: Option<Duration>,
        commit: Commit,
    ) -> Result<(), ProjectionRunError> {
        let repository = RebuildFixture {
            prepare_after,
            commit,
        };
        let tenant = TenantId::new("tenant-a").unwrap();
        rebuild_before_deadline(&repository, &tenant, Instant::now() + BUDGET).await
    }

    #[tokio::test(start_paused = true)]
    async fn deadline_before_commit_is_a_known_abort() {
        for preparation in [None, Some(BUDGET)] {
            assert!(matches!(
                attempt(preparation, Commit::ShouldNotStart).await,
                Err(ProjectionRunError::Deadline)
            ));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn deadline_waiting_for_commit_is_reported_as_unknown() {
        let error = attempt(Some(Duration::ZERO), Commit::Wait)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            ProjectionRunError::CommitOutcomeUnknown(None)
        ));
        assert_eq!(
            error.to_string(),
            "current-state rebuild commit outcome unknown. Wait for the database transaction to settle, then verify generation and revision before retrying."
        );
    }

    #[tokio::test(start_paused = true)]
    async fn commit_response_determines_the_process_result() {
        let immediate = Some(Duration::ZERO);
        assert!(attempt(immediate, Commit::Acknowledged).await.is_ok());
        assert!(matches!(
            attempt(immediate, Commit::Rejected).await,
            Err(ProjectionRunError::Repository(_))
        ));
        let lost = attempt(immediate, Commit::LostAcknowledgement)
            .await
            .unwrap_err();
        assert!(matches!(
            lost,
            ProjectionRunError::CommitOutcomeUnknown(Some(_))
        ));
        assert!(lost.source().is_some());
    }
}
