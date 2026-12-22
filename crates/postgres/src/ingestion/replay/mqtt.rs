//! MQTT v1 binds an event to a single immutable replay turn. Confirmation
//! reads historical evidence without manufacturing executable replay work.
use super::{PostgresReplayError, PostgresReplayRepository};
use crate::error::classify_database_error;
use fleetiq_domain::UnixTimeMillis;
use fleetiq_ingestion::{MqttBinding, MqttBindingFields, mqtt_message_id};
use fleetiq_protocol_sdk::replay_wire::replay_fingerprint;
use fleetiq_telemetry::AcceptedMessageId;
use sqlx::PgConnection;

/// Confirmation of durable acceptance only. Never a lease or delivery permit.
pub struct MqttAcceptance {
    id: AcceptedMessageId,
    received_at: UnixTimeMillis,
    execution: [u8; 32],
}

impl MqttAcceptance {
    /// Deterministic message and single-turn session identity.
    pub const fn id(&self) -> &AcceptedMessageId {
        &self.id
    }
    /// First durable receipt time, even on redelivery.
    pub const fn received_at(&self) -> UnixTimeMillis {
        self.received_at
    }
    /// Original execution fingerprint, which may require another worker.
    pub const fn execution(&self) -> &[u8; 32] {
        &self.execution
    }
}

struct Event<'a> {
    binding: &'a MqttBindingFields,
    frame: &'a [u8],
    key: &'a [u8; 16],
    id: AcceptedMessageId,
}

impl PostgresReplayRepository {
    /// Select historical validation by immutable origin, never by package
    /// name, payload shape, or the message ID prefix alone.
    /// # Errors
    /// Storage failures must defer execution, never select generic validation.
    pub async fn has_mqtt_origin(
        &self,
        work: &fleetiq_ingestion::ReplayWork,
    ) -> Result<bool, PostgresReplayError> {
        let message = work.message();
        // Migration 0060 constrains every origin ID to this namespace.
        if !message.id().as_str().starts_with("mqtt.v1.") {
            return Ok(false);
        }
        Ok(sqlx::query_scalar!(
            r"
            SELECT message_id
            FROM ingestion.mqtt_origins
            WHERE tenant_id = $1
                AND message_id = $2
            ",
            message.tenant_id().as_str(),
            message.id().as_str()
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(classify_database_error)?
        .is_some())
    }

    /// Accept an already authorized, isolated and validated MQTT v1 delivery.
    /// The caller must fence its external mapping throughout this operation and
    /// reauthorize live effects separately. No prior binding is an authorization.
    /// Returns absence on stale routing, conflict or missing durable evidence.
    ///
    /// # Errors
    /// Invalid input, storage failure or uncertain commit. Withhold all success
    /// responses and resolve uncertainty with a freshly authorized delivery.
    pub async fn accept_mqtt(
        &self,
        binding: &MqttBinding,
        frame: &[u8],
        received_at: UnixTimeMillis,
    ) -> Result<Option<MqttAcceptance>, PostgresReplayError> {
        let event = Event::new(binding, frame)?;
        let mut tx = self.pool.begin().await.map_err(classify_database_error)?;
        if !event.authorized(&mut tx).await? {
            return Ok(None);
        }
        // The unqualified session insert waits for a concurrent writer. A
        // separate READ COMMITTED statement can then see its entire commit.
        let existing = sqlx::query_scalar!(
            r"
            SELECT session_id
            FROM ingestion.replay_sessions
            WHERE tenant_id = $1
                AND session_id = $2
            ",
            binding.fields().route.route.tenant_id.as_str(),
            event.id.as_str()
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(classify_database_error)?;
        let fresh = existing.is_none() && event.reserve(&mut tx).await?;
        if fresh {
            event.check_capacity(&mut tx).await?;
        }
        if fresh && !event.insert(&mut tx, received_at).await? {
            // Never adopt a pre-existing generic raw fact or leave partial work.
            tx.rollback().await.map_err(classify_database_error)?;
            return Ok(None);
        }
        let Some(confirmation) = event.confirm(&mut tx).await? else {
            return Ok(None);
        };
        if fresh
            && (confirmation.received_at != received_at
                || confirmation.execution != replay_fingerprint())
        {
            return Ok(None);
        }
        tx.commit().await.map_err(classify_database_error)?;
        Ok(Some(confirmation))
    }
}

impl<'a> Event<'a> {
    fn new(binding: &'a MqttBinding, frame: &'a [u8]) -> Result<Self, PostgresReplayError> {
        let binding = binding.fields();
        let route = &binding.route.route;
        let identifier = binding.identifier.as_bytes();
        if frame.len() != 22 + identifier.len()
            || frame.first() != Some(&1)
            || frame.get(17).copied().map(usize::from) != Some(identifier.len())
            || frame.get(18..18 + identifier.len()) != Some(identifier)
        {
            return Err(PostgresReplayError::Invalid);
        }
        let key = frame
            .get(1..17)
            .and_then(|b| b.try_into().ok())
            .ok_or(PostgresReplayError::Invalid)?;
        let id = mqtt_message_id(&route.tenant_id, &route.device_asset_id, key)
            .map_err(|_| PostgresReplayError::Invalid)?;
        Ok(Self {
            binding,
            frame,
            key,
            id,
        })
    }

    async fn authorized(&self, db: &mut PgConnection) -> Result<bool, PostgresReplayError> {
        let b = self.binding;
        let r = &b.route.route;
        let release = &b.route.release;
        let digest = release.artifact_digest();
        let t = r.tenant_id.as_str();
        if sqlx::query_scalar!(
            "SELECT is_active FROM metadata.tenants WHERE tenant_id = $1 FOR SHARE",
            t
        )
        .fetch_optional(&mut *db)
        .await
        .map_err(classify_database_error)?
            != Some(true)
        {
            return Ok(false);
        }
        let size = i64::try_from(release.artifact_size_bytes().get())
            .map_err(|_| PostgresReplayError::Invalid)?;
        // Revision FKs require a registered device and exact admission.
        // Lock both mutable authorities through commit, including on retries.
        Ok(sqlx::query_scalar!(
            r"
            SELECT h.revision
            FROM ingestion.protocol_route_heads h
                JOIN ingestion.protocol_route_revisions r USING (tenant_id, device_asset_id, channel_id, revision)
                JOIN metadata.asset_external_identifiers i ON i.tenant_id = h.tenant_id
                    AND i.asset_id = h.device_asset_id
                JOIN metadata.protocol_package_releases p ON p.tenant_id = h.tenant_id
                    AND p.protocol_package_id = r.protocol_package_id
                    AND p.protocol_package_version = r.protocol_package_version
                JOIN ingestion.protocol_artifacts a ON a.tenant_id = p.tenant_id
                    AND a.artifact_sha256 = p.artifact_sha256
            WHERE h.tenant_id = $1
                AND h.device_asset_id = $2
                AND h.channel_id = $3
                AND h.revision = $4
                AND i.identifier_kind = 'gateway'
                AND i.authority = $5
                AND i.identifier_value = $6
                AND r.protocol_package_id = $7
                AND r.protocol_package_version = $8
                AND r.wit_world = 'identity-v1'
                AND r.policy_version = 1
                AND p.artifact_sha256 = $9
                AND p.artifact_size_bytes::bigint = $10
                AND octet_length(a.artifact_bytes) = p.artifact_size_bytes FOR SHARE OF h,
                i
            ",
            t,
            r.device_asset_id.as_str(),
            r.channel_id.as_str(),
            i64::from(r.revision.get()),
            b.authority.as_str(),
            &b.identifier,
            release.package().id().as_str(),
            release.package().version().as_str(),
            digest.as_bytes().as_slice(),
            size
        )
        .fetch_optional(db)
        .await
        .map_err(classify_database_error)?
        .is_some())
    }

    // Serialize only new MQTT admissions per tenant after resolving the
    // session race. Hash collisions cause extra waiting, never shared limits.
    async fn check_capacity(&self, db: &mut PgConnection) -> Result<(), PostgresReplayError> {
        let tenant = self.binding.route.route.tenant_id.as_str();
        sqlx::query!("SELECT pg_advisory_xact_lock(730, hashtext($1))", tenant)
            .execute(&mut *db)
            .await
            .map_err(classify_database_error)?;
        let pending = sqlx::query!(
            r#"
            SELECT count(*) AS "events!",
                coalesce(sum(size), 0)::bigint AS "bytes!",
                min(received_at_ms) AS oldest,
                floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint AS "now_ms!"
            FROM (
                SELECT octet_length(m.payload) AS size,
                    m.received_at_ms
                FROM ingestion.replay_work w
                    JOIN ingestion.accepted_messages m USING (tenant_id, message_id)
                WHERE w.tenant_id = $1
                    AND w.status = 'pending'
                LIMIT 1000) backlog
            "#,
            tenant
        )
        .fetch_one(db)
        .await
        .map_err(classify_database_error)?;
        let size = i64::try_from(self.frame.len()).map_err(|_| PostgresReplayError::Invalid)?;
        if pending.events >= 1000
            || pending.bytes + size > 1_048_576
            || pending
                .oldest
                .is_some_and(|oldest| pending.now_ms.saturating_sub(oldest) >= 60_000)
        {
            return Err(PostgresReplayError::Backpressure);
        }
        Ok(())
    }

    async fn reserve(&self, db: &mut PgConnection) -> Result<bool, PostgresReplayError> {
        let r = &self.binding.route.route;
        let release = &self.binding.route.release;
        let execution = replay_fingerprint();
        let digest = release.artifact_digest();
        Ok(sqlx::query!(
            r"
            INSERT INTO ingestion.replay_sessions (
                tenant_id,
                session_id,
                device_asset_id,
                protocol_package_id,
                protocol_package_version,
                artifact_sha256,
                wit_world,
                admission_policy,
                execution_policy,
                execution_sha256)
            VALUES (
                $1,
                $2,
                $3,
                $4,
                $5,
                $6,
                'identity-v1',
                1,
                1,
                $7)
            ON CONFLICT
                DO NOTHING
            ",
            r.tenant_id.as_str(),
            self.id.as_str(),
            r.device_asset_id.as_str(),
            release.package().id().as_str(),
            release.package().version().as_str(),
            digest.as_bytes().as_slice(),
            execution.as_slice()
        )
        .execute(db)
        .await
        .map_err(classify_database_error)?
        .rows_affected()
            == 1)
    }

    async fn insert(
        &self,
        db: &mut PgConnection,
        received_at: UnixTimeMillis,
    ) -> Result<bool, PostgresReplayError> {
        let b = self.binding;
        let r = &b.route.route;
        let p = b.route.release.package();
        let t = r.tenant_id.as_str();
        let id = self.id.as_str();
        if sqlx::query!(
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
                $4,
                $5,
                $6,
                $7)
            ON CONFLICT
                DO NOTHING
            ",
            t,
            id,
            r.device_asset_id.as_str(),
            p.id().as_str(),
            p.version().as_str(),
            received_at.get(),
            self.frame
        )
        .execute(&mut *db)
        .await
        .map_err(classify_database_error)?
        .rows_affected()
            != 1
        {
            return Ok(false);
        }
        if sqlx::query!(
            r"
            INSERT INTO ingestion.replay_work (
                tenant_id,
                message_id,
                session_id,
                SEQUENCE,
                pre_state)
            VALUES ($1,
                $2,
                $2,
                1,
                ''::bytea)
            ON CONFLICT
                DO NOTHING
            ",
            t,
            id
        )
        .execute(&mut *db)
        .await
        .map_err(classify_database_error)?
        .rows_affected()
            != 1
        {
            return Ok(false);
        }
        self.insert_origin(db).await
    }

    async fn insert_origin(&self, db: &mut PgConnection) -> Result<bool, PostgresReplayError> {
        let b = self.binding;
        let r = &b.route.route;
        let t = r.tenant_id.as_str();
        let id = self.id.as_str();
        Ok(sqlx::query!(
            r"
            INSERT INTO ingestion.mqtt_origins (
                tenant_id,
                message_id,
                device_asset_id,
                event_key,
                channel_id,
                route_revision,
                broker,
                principal,
                client_id,
                uplink,
                authority,
                identifier)
            VALUES (
                $1,
                $2,
                $3,
                $4,
                $5,
                $6,
                $7,
                $8,
                $9,
                $10,
                $11,
                $12)
            ON CONFLICT
                DO NOTHING
            ",
            t,
            id,
            r.device_asset_id.as_str(),
            self.key.as_slice(),
            r.channel_id.as_str(),
            i64::from(r.revision.get()),
            &b.broker,
            &b.principal,
            &b.client_id,
            &b.uplink,
            b.authority.as_str(),
            &b.identifier
        )
        .execute(db)
        .await
        .map_err(classify_database_error)?
        .rows_affected()
            == 1)
    }

    // Only the first receipt time and original worker fingerprint are
    // recovered. Compare every other immutable field against today's input.
    async fn confirm(
        self,
        db: &mut PgConnection,
    ) -> Result<Option<MqttAcceptance>, PostgresReplayError> {
        let b = self.binding;
        let r = &b.route.route;
        let release = &b.route.release;
        let digest = release.artifact_digest();
        let row = sqlx::query!(
            r"
            SELECT m.received_at_ms,
                s.execution_sha256
            FROM ingestion.mqtt_origins o
                JOIN ingestion.accepted_messages m USING (tenant_id, message_id, device_asset_id)
                JOIN ingestion.replay_work w USING (tenant_id, message_id)
                JOIN ingestion.replay_sessions s ON s.tenant_id = w.tenant_id
                    AND s.session_id = w.session_id
            WHERE o.tenant_id = $1
                AND o.message_id = $2
                AND o.device_asset_id = $3
                AND o.event_key = $4
                AND o.channel_id = $5
                AND o.route_revision = $6
                AND o.broker = $7
                AND o.principal = $8
                AND o.client_id = $9
                AND o.uplink = $10
                AND o.authority = $11
                AND o.identifier = $12
                AND m.protocol_package_id = $13
                AND m.protocol_package_version = $14
                AND m.payload = $15
                AND s.artifact_sha256 = $16
                AND s.device_asset_id = o.device_asset_id
                AND s.protocol_package_id = m.protocol_package_id
                AND s.protocol_package_version = m.protocol_package_version
                AND s.wit_world = 'identity-v1'
                AND s.execution_policy = 1
                AND s.admission_policy = 1
                AND w.session_id = o.message_id
                AND w.sequence = 1
                AND octet_length(w.pre_state) = 0
            ",
            r.tenant_id.as_str(),
            self.id.as_str(),
            r.device_asset_id.as_str(),
            self.key.as_slice(),
            r.channel_id.as_str(),
            i64::from(r.revision.get()),
            &b.broker,
            &b.principal,
            &b.client_id,
            &b.uplink,
            b.authority.as_str(),
            &b.identifier,
            release.package().id().as_str(),
            release.package().version().as_str(),
            self.frame,
            digest.as_bytes().as_slice()
        )
        .fetch_optional(db)
        .await
        .map_err(classify_database_error)?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(MqttAcceptance {
            id: self.id,
            received_at: UnixTimeMillis::new(row.received_at_ms),
            execution: row
                .execution_sha256
                .try_into()
                .map_err(|_| PostgresReplayError::Invalid)?,
        }))
    }
}

impl std::fmt::Debug for MqttAcceptance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MqttAcceptance").finish_non_exhaustive()
    }
}
