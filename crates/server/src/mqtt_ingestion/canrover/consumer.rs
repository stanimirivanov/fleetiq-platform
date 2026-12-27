//! Tenant-scoped `FleetIQ` application consumption, independent of MQTT.
use super::{
    Failure, MqttAuthorizationError, PgConnectOptions, PgPool, PgPoolOptions, Unavailable,
    authorization,
};
use fleetiq_canrover::{ApplicationKind, ApplicationRecord, QueueRing};
use fleetiq_domain::TenantId;
use fleetiq_ingestion::mqtt::canrover::Ring;
use fleetiq_postgres::{CanroverClaim, CanroverEffect, CanroverInput, CanroverResult};
use std::{fmt, time::Duration};

/// Trusted, opt-in `FleetIQ` worker for one tenant. Holds no subscriber,
/// broker or protocol worker handle. Uses an independent bounded pool.
pub struct CanroverConsumer {
    pub(super) pool: PgPool,
    pub(super) tenant: TenantId,
}

impl fmt::Debug for CanroverConsumer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CanroverConsumer").finish_non_exhaustive()
    }
}

impl CanroverConsumer {
    /// Supply the trusted worker assignment and its own database role.
    /// Never select a tenant from a message or an unauthenticated request.
    /// # Errors
    /// Fails if the current platform ledger cannot be confirmed.
    pub async fn open(database: PgConnectOptions, tenant: TenantId) -> Result<Self, Failure> {
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .acquire_timeout(Duration::from_secs(3))
            .connect_lazy_with(
                database.options([("lock_timeout", "2s"), ("statement_timeout", "4s")]),
            );
        crate::SchemaMode::Check
            .prepare(&pool)
            .await
            .map_err(|_| Unavailable)?;
        Ok(Self { pool, tenant })
    }

    /// Apply one due handoff. False means no eligible unlocked work now.
    /// Poll again after idle backoff. Cancellation can leave a claim for
    /// expiry or a committed result, both safe to resume with a new call.
    /// # Errors
    /// Stops on stale leases, suspension, malformed evidence or storage
    /// failure. Never requests a device retry or issues a receipt.
    pub async fn consume_one(&self) -> Result<bool, Failure> {
        let Some(claim) = CanroverClaim::next(&self.pool, &self.tenant)
            .await
            .map_err(authorization)?
        else {
            return Ok(false);
        };
        complete(&claim).await?;
        Ok(true)
    }
}

pub(super) async fn complete(claim: &CanroverClaim) -> Result<(), Failure> {
    claim.complete(project).await.map_err(authorization)
}

fn project(input: &CanroverInput) -> Result<CanroverResult<'_>, MqttAuthorizationError> {
    let ring = match input.ring {
        Ring::Event => QueueRing::Event,
        Ring::Telemetry => QueueRing::Telemetry,
    };
    let record = ApplicationRecord::read(
        &input.stable,
        &input.org,
        &input.did,
        ring,
        input.boot,
        input.sequence,
    )
    .map_err(|_| MqttAuthorizationError::Denied)?;
    let effect = match record.kind {
        ApplicationKind::Event {
            key,
            slot,
            severity,
        } => CanroverEffect::Event {
            key,
            slot,
            severity,
        },
        ApplicationKind::DeviceAlarm {
            key,
            id,
            bus,
            severity,
        } => CanroverEffect::DeviceAlarm {
            key,
            id,
            bus,
            severity,
        },
        ApplicationKind::Diagnostic {
            uptime,
            dropped,
            quarantined,
        } => CanroverEffect::Diagnostic {
            uptime,
            dropped,
            quarantined,
        },
    };
    Ok(CanroverResult {
        clock: record.clock,
        source_ms: record.source_ms,
        age: record.age,
        effect,
    })
}
