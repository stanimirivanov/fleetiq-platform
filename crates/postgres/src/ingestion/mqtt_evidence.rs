//! Mutable subscriber evidence is independent of immutable acceptance and replay.
use super::PostgresIngestionDiagnostics;
use crate::error::{PostgresRepositoryError, classify_database_error};
use fleetiq_domain::{AssetId, TenantId};
use fleetiq_ingestion::mqtt::{
    MqttAuthorizationError,
    canrover::{BrokerPolicy, StateScope},
};
use fleetiq_ingestion::{MqttBinding, MqttConnectionEvidence, MqttConnectionState};
use sqlx::{PgConnection, PgPool};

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
        self.allocate(&route.tenant_id, &route.device_asset_id)
            .await
    }

    /// Allocate an independent adapter generation after FMS preflight.
    /// # Errors
    /// Denies changed rights or retirement and reports unavailable storage.
    pub async fn begin_canrover_connection(
        &self,
        scope: &StateScope,
        policy: &BrokerPolicy,
    ) -> Result<MqttConnection, MqttAuthorizationError> {
        let route = &scope.authorize(policy)?.route.route;
        self.allocate(&route.tenant_id, &route.device_asset_id)
            .await
            .map_err(|_| MqttAuthorizationError::Unavailable)
    }

    async fn allocate(
        &self,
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
        .fetch_one(&self.pool)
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
        .execute(&self.pool)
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
