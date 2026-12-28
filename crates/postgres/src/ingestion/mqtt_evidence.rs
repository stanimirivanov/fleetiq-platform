//! Mutable subscriber evidence is independent of immutable acceptance and replay.
mod publication;
use super::{PostgresCanroverCommit, PostgresIngestionDiagnostics};
use crate::error::{PostgresRepositoryError, classify_database_error};
use fleetiq_domain::{AssetId, TenantId};
use fleetiq_ingestion::mqtt::{
    MqttAuthorizationError::{self, Denied, Unavailable},
    canrover::{AdapterPermit, Mapping},
};
use fleetiq_ingestion::{MqttBinding, MqttConnectionEvidence, MqttConnectionState};
pub use publication::CanroverPublication;
use sqlx::{Executor, PgConnection, PgPool, Postgres, Transaction};

/// One verified receipt attempt, including the arrival of this particular copy.
pub struct CanroverReceiptAttempt {
    /// Original durable identity under the assignment.
    pub id: fleetiq_telemetry::AcceptedMessageId,
    /// Disposition of this copy, which may conflict with the winner.
    pub outcome: super::BootOutcome,
    /// Arrival at the subscriber.
    pub received: fleetiq_domain::UnixTimeMillis,
    /// Delivery on the recovery channel.
    pub recovery: bool,
}

impl std::fmt::Debug for CanroverReceiptAttempt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CanroverReceiptAttempt")
            .finish_non_exhaustive()
    }
}

/// Fenced writer for one subscriber attempt. Never supplied to a replay worker.
#[derive(Clone, Debug)]
pub struct MqttConnection {
    pool: PgPool,
    tenant: TenantId,
    device: AssetId,
    generation: i64,
}

impl PostgresIngestionDiagnostics {
    /// Allocate an attempt before opening the commissioned adapter connection.
    /// The atomic increment serializes reconnects across process restarts.
    /// # Errors
    /// Returns a persistence error if the attempt cannot be recorded.
    pub async fn begin_mqtt_connection(
        &self,
        binding: &MqttBinding,
    ) -> Result<MqttConnection, PostgresRepositoryError> {
        let route = &binding.fields().route.route;
        self.allocate(&self.pool, &route.tenant_id, &route.device_asset_id)
            .await
    }

    /// Allocate an independent adapter generation during FMS preflight.
    /// # Errors
    /// Denies changed rights or retirement and reports unavailable storage.
    pub async fn begin_canrover_connection(
        &self,
        permit: AdapterPermit<'_>,
    ) -> Result<CanroverConnection, MqttAuthorizationError> {
        let mut tx = adapter_transaction(&self.pool, &permit).await?;
        let mapping = permit.mapping();
        let route = &mapping.route.route;
        let writer = self
            .allocate(&mut *tx, &route.tenant_id, &route.device_asset_id)
            .await
            .map_err(|_| Unavailable)?;
        tx.commit().await.map_err(|_| Unavailable)?;
        Ok(CanroverConnection {
            writer,
            mapping: std::sync::Arc::new(mapping.clone()),
        })
    }

    async fn allocate<'e>(
        &self,
        db: impl Executor<'e, Database = Postgres>,
        tenant: &TenantId,
        device: &AssetId,
    ) -> Result<MqttConnection, PostgresRepositoryError> {
        let generation = sqlx::query_scalar!(
            r"
            INSERT INTO ingestion.mqtt_subscriber_evidence AS e (
                tenant_id,
                device_asset_id,
                generation,
                state,
                observed_at)
            VALUES (
                $1,
                $2,
                1,
                'connecting',
                statement_timestamp())
            ON CONFLICT (
                tenant_id,
                device_asset_id)
                DO UPDATE SET
                    generation = e.generation + 1,
                    state = EXCLUDED.state,
                    observed_at = EXCLUDED.observed_at
                RETURNING generation
            ",
            tenant.as_str(),
            device.as_str()
        )
        .fetch_one(db)
        .await
        .map_err(classify_database_error)?;
        Ok(MqttConnection {
            pool: self.pool.clone(),
            tenant: tenant.clone(),
            device: device.clone(),
            generation,
        })
    }
}

impl MqttConnection {
    /// Record a live adapter event. Older attempts, regressions and events after
    /// disconnection cannot refresh the observation. Only a new attempt can reopen it.
    /// # Errors
    /// Returns a persistence error if the observation cannot be submitted.
    pub async fn observe(&self, state: MqttConnectionState) -> Result<(), PostgresRepositoryError> {
        self.observe_on(&self.pool, state).await
    }

    async fn observe_on<'e>(
        &self,
        db: impl Executor<'e, Database = Postgres>,
        state: MqttConnectionState,
    ) -> Result<(), PostgresRepositoryError> {
        let state = match state {
            MqttConnectionState::Connecting => return Ok(()),
            MqttConnectionState::Connected => "connected",
            MqttConnectionState::Subscribed => "subscribed",
            MqttConnectionState::Disconnected => "disconnected",
        };
        sqlx::query!(
            r"
            UPDATE
                ingestion.mqtt_subscriber_evidence
            SET state = $4,
                observed_at = statement_timestamp()
            WHERE tenant_id = $1
                AND device_asset_id = $2
                AND generation = $3
                AND state <> 'disconnected'
                AND (state <> 'subscribed'
                    OR $4 <> 'connected')
            ",
            self.tenant.as_str(),
            self.device.as_str(),
            self.generation,
            state
        )
        .execute(db)
        .await
        .map_err(classify_database_error)?;
        Ok(())
    }
}

pub(super) async fn read(
    connection: &mut PgConnection,
    tenant: &TenantId,
    device: &AssetId,
) -> Result<Option<MqttConnectionEvidence>, PostgresRepositoryError> {
    let Some(row) = sqlx::query!(
        r#"
        SELECT generation,
            state,
            floor(extract(epoch FROM observed_at) * 1000)::bigint AS "observed_at_ms!"
        FROM ingestion.mqtt_subscriber_evidence
        WHERE tenant_id = $1
            AND device_asset_id = $2
        "#,
        tenant.as_str(),
        device.as_str()
    )
    .fetch_optional(connection)
    .await
    .map_err(classify_database_error)?
    else {
        return Ok(None);
    };
    let state = match row.state.as_str() {
        "connecting" => MqttConnectionState::Connecting,
        "connected" => MqttConnectionState::Connected,
        "subscribed" => MqttConnectionState::Subscribed,
        "disconnected" => MqttConnectionState::Disconnected,
        _ => {
            return Err(PostgresRepositoryError::CorruptData {
                field: "mqtt_subscriber_evidence.state",
                message: "unknown adapter state".into(),
            });
        }
    };
    MqttConnectionEvidence::new(row.generation, state, row.observed_at_ms)
        .map(Some)
        .ok_or_else(|| PostgresRepositoryError::CorruptData {
            field: "mqtt_subscriber_evidence",
            message: "invalid generation or observation expiry".into(),
        })
}

/// Generation-fenced FMS writer. A positive observation additionally
/// requires a current live session and an unchanged database assignment.
#[derive(Clone)]
pub struct CanroverConnection {
    writer: MqttConnection,
    mapping: std::sync::Arc<Mapping>,
}

async fn adapter_transaction(
    pool: &PgPool,
    permit: &AdapterPermit<'_>,
) -> Result<Transaction<'static, Postgres>, MqttAuthorizationError> {
    let mut tx = pool.begin().await.map_err(|_| Unavailable)?;
    PostgresCanroverCommit::lock_assignment(&mut tx, permit.mapping(), permit.registration())
        .await?;
    Ok(tx)
}

impl CanroverConnection {
    /// Record a SUBACK or keepalive on the original connection.
    /// # Errors
    /// Denies stale authority and reports unavailable storage.
    pub async fn subscribed(
        &self,
        permit: AdapterPermit<'_>,
    ) -> Result<(), MqttAuthorizationError> {
        if permit.mapping() != self.mapping.as_ref() {
            return Err(Denied);
        }
        let mut tx = adapter_transaction(&self.writer.pool, &permit).await?;
        self.writer
            .observe_on(&mut *tx, MqttConnectionState::Subscribed)
            .await
            .map_err(|_| Unavailable)?;
        tx.commit().await.map_err(|_| Unavailable)
    }

    /// Close only this generation, including after local authority is gone.
    /// # Errors
    /// Reports unavailable storage.
    pub async fn disconnected(&self) -> Result<(), MqttAuthorizationError> {
        self.writer
            .observe(MqttConnectionState::Disconnected)
            .await
            .map_err(|_| Unavailable)
    }
}

impl std::fmt::Debug for CanroverConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CanroverConnection").finish_non_exhaustive()
    }
}

impl CanroverConnection {
    async fn check_owner(
        &self,
        tx: &mut PgConnection,
        permit: &AdapterPermit<'_>,
    ) -> Result<(), MqttAuthorizationError> {
        if permit.mapping() != self.mapping.as_ref() {
            return Err(Denied);
        }
        PostgresCanroverCommit::lock_assignment(tx, permit.mapping(), permit.registration())
            .await?;
        let generation = sqlx::query_scalar!(
            r"
            SELECT generation
            FROM ingestion.mqtt_subscriber_evidence
            WHERE tenant_id = $1
                AND device_asset_id = $2
                AND state = 'subscribed' FOR SHARE
            ",
            self.writer.tenant.as_str(),
            self.writer.device.as_str()
        )
        .fetch_optional(tx)
        .await
        .map_err(|_| Unavailable)?;
        if generation != Some(self.writer.generation) {
            return Err(Denied);
        }
        Ok(())
    }

    /// Observe one confirmed `QoS` 1 receipt after settlement. Never retry
    /// on cancellation or failure. This does not refresh adapter evidence.
    /// # Errors
    /// Refuses stale ownership, inconsistent evidence or a failed write.
    pub async fn record_receipt(
        &self,
        permit: AdapterPermit<'_>,
        attempt: &CanroverReceiptAttempt,
        latency: std::time::Duration,
    ) -> Result<(), MqttAuthorizationError> {
        let mut tx = self.writer.pool.begin().await.map_err(|_| Unavailable)?;
        // Cancelling a client future can leave a statement running under
        // the assignment locks. Bound the server before acquiring them.
        sqlx::query!("SET LOCAL statement_timeout = '100ms'")
            .execute(&mut *tx)
            .await
            .map_err(|_| Unavailable)?;
        self.check_owner(&mut tx, &permit).await?;
        let latency_ms = i32::try_from(latency.as_millis()).map_err(|_| Denied)?;
        sqlx::query!(
            r"
            INSERT INTO ingestion.canrover_receipt_timings (
                tenant_id,
                device_asset_id,
                message_id,
                outcome,
                received_at_ms,
                recovery,
                latency_ms)
            VALUES (
                $1,
                $2,
                $3,
                $4,
                $5,
                $6,
                $7)
            ",
            self.writer.tenant.as_str(),
            self.writer.device.as_str(),
            attempt.id.as_str(),
            attempt.outcome.persisted_name(),
            attempt.received.get(),
            attempt.recovery,
            latency_ms
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| Unavailable)?;
        tx.commit().await.map_err(|_| Unavailable)
    }
}
