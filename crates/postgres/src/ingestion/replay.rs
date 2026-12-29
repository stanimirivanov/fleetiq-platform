//! Replay persistence: tenant/session lock precedes work/result locks.
mod claim;
mod completion;
mod enqueue;
mod mqtt;
pub use mqtt::MqttAcceptance;
mod row;
use crate::{PostgresDecodedObservationLogError, PostgresRepositoryError};
use fleetiq_ingestion::{
    DecodedObservationBatch, PendingReplayWork, ReplayLease, ReplayRepository, ReplayWork,
};
use sqlx::PgPool;
use std::time::Duration;
/// PostgreSQL-backed durable protocol replay and atomic checkpoint completion.
#[derive(Clone, Debug)]
pub struct PostgresReplayRepository {
    pool: PgPool,
}
impl PostgresReplayRepository {
    /// Uses an existing runtime pool; does not migrate or spawn a worker.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}
impl ReplayRepository for PostgresReplayRepository {
    type Error = PostgresReplayError;
    async fn enqueue(&self, work: &PendingReplayWork) -> Result<Option<ReplayWork>, Self::Error> {
        self.enqueue_work(work).await
    }
    async fn claim(&self) -> Result<Option<ReplayLease>, Self::Error> {
        self.claim_work(None).await
    }
    async fn complete(
        &self,
        lease: &ReplayLease,
        batch: &DecodedObservationBatch,
        state: &[u8],
    ) -> Result<bool, Self::Error> {
        self.finish(lease, batch, state, None).await
    }
    async fn poison(&self, lease: &ReplayLease) -> Result<bool, Self::Error> {
        self.poison_measured(lease, None).await
    }
    async fn complete_measured(
        &self,
        lease: &ReplayLease,
        batch: &DecodedObservationBatch,
        state: &[u8],
        elapsed: Option<Duration>,
    ) -> Result<bool, Self::Error> {
        self.finish(lease, batch, state, elapsed).await
    }
    async fn poison_measured(
        &self,
        lease: &ReplayLease,
        elapsed: Option<Duration>,
    ) -> Result<bool, Self::Error> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(crate::error::classify_database_error)?;
        let result = sqlx::query!(
            r"
            UPDATE
                ingestion.replay_work
            SET status = 'poisoned'
            WHERE tenant_id = $1
                AND message_id = $2
                AND generation = $3
                AND status = 'pending'
                AND lease_until_ms > floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint
            ",
            lease.work.message().tenant_id().as_str(),
            lease.work.message().id().as_str(),
            lease.generation
        )
        .execute(&mut *tx)
        .await
        .map_err(crate::error::classify_database_error)?;
        if result.rows_affected() != 1 {
            return Ok(false);
        }
        close_attempt(&mut tx, lease, "poisoned", elapsed).await?;
        tx.commit()
            .await
            .map_err(crate::error::classify_database_error)?;
        Ok(true)
    }
}

// Called only after winning the replay_work fence in this same transaction.
// An older writer may have claimed without recording an attempt. Never backfill.
async fn close_attempt(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    lease: &ReplayLease,
    outcome: &str,
    elapsed: Option<Duration>,
) -> Result<(), PostgresReplayError> {
    let micros = elapsed.and_then(|d| i64::try_from(d.as_micros()).ok());
    sqlx::query!(
        r"
        UPDATE
            ingestion.replay_attempts
        SET closed_at_ms = floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint,
            outcome = $4,
            worker_elapsed_us = $5
        WHERE tenant_id = $1
            AND message_id = $2
            AND generation = $3
            AND outcome IS NULL
        ",
        lease.work.message().tenant_id().as_str(),
        lease.work.message().id().as_str(),
        lease.generation,
        outcome,
        micros
    )
    .execute(&mut **tx)
    .await
    .map_err(crate::error::classify_database_error)?;
    Ok(())
}

/// Typed failures preserve storage causes without exposing replay payloads.
#[derive(Debug)]
pub enum PostgresReplayError {
    /// Database failure or invalid reconstructed state.
    Repository(PostgresRepositoryError),
    /// Conflicting or unavailable decoded-result append.
    Decoded(PostgresDecodedObservationLogError),
    /// New MQTT events must wait for the tenant replay backlog to drain.
    Backpressure,
    /// Invalid replay input supplied by the trusted caller.
    Invalid,
}
impl From<PostgresRepositoryError> for PostgresReplayError {
    fn from(e: PostgresRepositoryError) -> Self {
        Self::Repository(e)
    }
}
impl From<PostgresDecodedObservationLogError> for PostgresReplayError {
    fn from(e: PostgresDecodedObservationLogError) -> Self {
        Self::Decoded(e)
    }
}
impl std::fmt::Display for PostgresReplayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("durable replay operation failed")
    }
}
impl std::error::Error for PostgresReplayError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Repository(e) => Some(e),
            Self::Decoded(e) => Some(e),
            Self::Invalid | Self::Backpressure => None,
        }
    }
}

impl fleetiq_ingestion::LiveReplayRepository for PostgresReplayRepository {
    async fn claim_exact(
        &self,
        message: &fleetiq_telemetry::AcceptedMessage,
    ) -> Result<Option<ReplayLease>, Self::Error> {
        self.claim_work(Some((message.tenant_id().as_str(), message.id().as_str())))
            .await
    }
}
