//! A boot is already decoded and needs application delivery, not a second
//! decoder queue. The original route revision pins the successful admission.
use super::PostgresCanroverCommit;
use fleetiq_domain::UnixTimeMillis;
use fleetiq_ingestion::mqtt::{
    MqttAuthorizationError::{self, Denied, Unavailable},
    canrover::{Candidate, Mapping},
};
use fleetiq_protocol_sdk::replay_wire::replay_fingerprint;
use fleetiq_telemetry::AcceptedMessageId;
use sqlx::{PgConnection, PgPool};
use std::{fmt, num::NonZeroU32};

/// Evidence from the host's validated boot turn. The host checks any winning
/// publication against this input before transferring the transaction.
pub struct BootPublication<'a> {
    /// Caller-assigned v1 record identity under the commissioned scope.
    pub id: &'a AcceptedMessageId,
    /// Original creating boot.
    pub boot: NonZeroU32,
    /// Original ring E sequence.
    pub sequence: u32,
    /// Host arrival time of this delivery.
    pub received: UnixTimeMillis,
    /// Exact inbound publication.
    pub payload: &'a [u8],
    /// Original backlog flag.
    pub history: bool,
    /// Complete deterministic comparison bytes.
    pub stable: &'a [u8],
}

impl fmt::Debug for BootPublication<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BootPublication").finish_non_exhaustive()
    }
}

impl BootPublication<'_> {
    /// Stage a new event or check the committed winner under READ COMMITTED.
    /// Always transfer the returned transaction to the same candidate's
    /// commissioning guard. Staging alone never releases a receipt.
    ///
    /// # Errors
    /// Denies incomplete or inconsistent evidence. Drop rolls back any writes.
    /// On storage failure reauthorize and retry the entire delivery.
    pub async fn stage(
        &self,
        pool: &PgPool,
        candidate: &Candidate,
        matches_original: impl FnOnce(&[u8], bool) -> bool,
    ) -> Result<PostgresCanroverCommit, MqttAuthorizationError> {
        let mapping = candidate.mapping();
        let route = &mapping.route.route;
        let tenant = route.tenant_id.as_str();
        let topic = format!(
            "fms/v1/{}/dev/{}/evt",
            mapping.org, mapping.device.client_id
        );
        if candidate.topic() != topic {
            return Err(Denied);
        }
        let mut tx = pool.begin().await.map_err(|_| Unavailable)?;
        let inserted = self.reserve(&mut tx, mapping).await?;
        if inserted {
            self.insert(&mut tx, mapping, &topic).await?;
        }
        let winner = sqlx::query!(
            r"
            SELECT m.payload,
                m.received_at_ms,
                e.history,
                e.execution_sha256
            FROM ingestion.canrover_events e
                JOIN ingestion.accepted_messages m USING (tenant_id, message_id, device_asset_id)
                JOIN ingestion.canrover_application_work w USING (tenant_id, message_id)
            WHERE e.tenant_id = $1
                AND e.message_id = $2
                AND e.device_asset_id = $3
                AND e.channel_id = $4
                AND e.route_revision = $5
                AND e.authority = $6
                AND e.org = $7
                AND e.did = $8
                AND e.ring = 'e'
                AND e.boot = $9
                AND e.ring_sequence = $10
                AND e.topic = $11
                AND e.qos = 1
                AND e.stable_bytes = $12
                AND e.outcome = 'accepted'
                AND e.execution_policy = 1
                AND w.status = 'pending'
                AND m.protocol_package_id = 'canrover.fms'
                AND m.protocol_package_version = '1'
            ",
            tenant,
            self.id.as_str(),
            route.device_asset_id.as_str(),
            route.channel_id.as_str(),
            i64::from(route.revision.get()),
            mapping.authority.as_str(),
            &mapping.org,
            &mapping.device.client_id,
            i64::from(self.boot.get()),
            i64::from(self.sequence),
            topic,
            self.stable
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Unavailable)?
        .ok_or(Denied)?;
        if !matches_original(&winner.payload, winner.history)
            || (inserted
                && (winner.received_at_ms != self.received.get()
                    || winner.payload != self.payload
                    || winner.history != self.history
                    || winner.execution_sha256 != replay_fingerprint()))
        {
            return Err(Denied);
        }
        Ok(PostgresCanroverCommit::new(tx))
    }

    async fn reserve(
        &self,
        db: &mut PgConnection,
        mapping: &Mapping,
    ) -> Result<bool, MqttAuthorizationError> {
        let route = &mapping.route.route;
        // Both accepted-message arbiters name this ID. Wait for a competing
        // insert here and read its complete commit in a separate statement.
        Ok(sqlx::query!(
            r"
            INSERT INTO ingestion.accepted_messages (
                tenant_id,
                message_id,
                device_asset_id,
                protocol_package_id,
                protocol_package_version,
                received_at_ms,
                payload)
            VALUES (
                $1,
                $2,
                $3,
                'canrover.fms',
                '1',
                $4,
                $5)
            ON CONFLICT
                DO NOTHING
            ",
            route.tenant_id.as_str(),
            self.id.as_str(),
            route.device_asset_id.as_str(),
            self.received.get(),
            self.payload
        )
        .execute(db)
        .await
        .map_err(|_| Unavailable)?
        .rows_affected()
            == 1)
    }

    async fn insert(
        &self,
        db: &mut PgConnection,
        mapping: &Mapping,
        topic: &str,
    ) -> Result<(), MqttAuthorizationError> {
        let route = &mapping.route.route;
        let execution = replay_fingerprint();
        let written = sqlx::query!(
            r"
            WITH event AS (
                INSERT INTO ingestion.canrover_events (
                    tenant_id,
                    message_id,
                    device_asset_id,
                    channel_id,
                    route_revision,
                    authority,
                    org,
                    did,
                    ring,
                    boot,
                    ring_sequence,
                    topic,
                    qos,
                    history,
                    stable_bytes,
                    execution_policy,
                    execution_sha256,
                    outcome)
                VALUES (
                    $1,
                    $2,
                    $3,
                    $4,
                    $5,
                    $6,
                    $7,
                    $8,
                    'e',
                    $9,
                    $10,
                    $11,
                    1,
                    $12,
                    $13,
                    1,
                    $14,
                    'accepted')
            RETURNING tenant_id,
                message_id)
            INSERT INTO ingestion.canrover_application_work (
                tenant_id,
                message_id,
                status)
            SELECT tenant_id,
                message_id,
                'pending'
            FROM event
            ",
            route.tenant_id.as_str(),
            self.id.as_str(),
            route.device_asset_id.as_str(),
            route.channel_id.as_str(),
            i64::from(route.revision.get()),
            mapping.authority.as_str(),
            &mapping.org,
            &mapping.device.client_id,
            i64::from(self.boot.get()),
            i64::from(self.sequence),
            topic,
            self.history,
            self.stable,
            execution.as_slice()
        )
        .execute(db)
        .await
        .map_err(|_| Unavailable)?;
        if written.rows_affected() != 1 {
            return Err(Denied);
        }
        Ok(())
    }
}
