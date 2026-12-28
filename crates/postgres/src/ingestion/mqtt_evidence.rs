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
