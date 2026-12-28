use super::{BatchTime, PostgresCanroverCommit, canrover_state::lock_device};
use fleetiq_ingestion::mqtt::{
    MqttAuthorizationError::{self, Denied, Unavailable},
    canrover::{AdapterPermit, Norm, Ring},
};
use fleetiq_protocol_sdk::replay_wire::replay_fingerprint;
use fleetiq_telemetry::AcceptedMessageId;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use std::{fmt, num::NonZeroU32};

/// One accepted T input under the commissioned normaliser's authority.
/// Dropping the selection never schedules work.
pub struct CanroverBatch<'a> {
    pool: &'a PgPool,
    permit: &'a AdapterPermit<'a>,
    id: AcceptedMessageId,
    topic: String,
    publication: Vec<u8>,
    stable: Vec<u8>,
    catalogue: String,
}

/// One historical telemetry projection without equipment or custody effects.
pub struct CanroverInterpretation {
    /// Recorded worker result, artifact and acquisition evidence.
    pub context: Value,
    /// Logical telemetry message at this revision.
    pub body: Value,
}

impl fmt::Debug for CanroverInterpretation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CanroverInterpretation")
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for CanroverBatch<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CanroverBatch").finish_non_exhaustive()
    }
}

impl<'a> CanroverBatch<'a> {
    /// List estimated T identities across this assignment in one bounded read.
    /// A later arrival can improve a neighboring boot as well as its own.
    /// # Errors
    /// Deny missing rights, stale authority or history beyond the pilot bound.
    pub async fn estimated(
        pool: &PgPool,
        permit: &AdapterPermit<'_>,
    ) -> Result<Vec<(NonZeroU32, u32)>, MqttAuthorizationError> {
        permit.output_topic(Norm::Telemetry)?;
        let mapping = permit.mapping();
        let route = &mapping.route.route;
        let mut tx = pool.begin().await.map_err(|_| Unavailable)?;
        PostgresCanroverCommit::lock_assignment(&mut tx, mapping, permit.registration()).await?;
        let rows = sqlx::query!(
            r"
            SELECT e.boot,
                e.ring_sequence
            FROM ingestion.canrover_events e
                JOIN ingestion.canrover_latest_decoded d USING (tenant_id, message_id)
            WHERE e.tenant_id = $1
                AND e.device_asset_id = $2
                AND e.org = $3
                AND e.did = $4
                AND e.channel_id = $5
                AND e.route_revision = $6
                AND e.authority = $7
                AND e.execution_sha256 = $8
                AND d.context -> 'artifact' = $9::jsonb
                AND d.context #>> '{resolution,basis,source}' = 'estimated'
            ORDER BY e.boot,
                e.ring_sequence
            LIMIT 4097
            ",
            route.tenant_id.as_str(),
            route.device_asset_id.as_str(),
            &mapping.org,
            &mapping.device.client_id,
            route.channel_id.as_str(),
            i64::from(route.revision.get()),
            mapping.authority.as_str(),
            &replay_fingerprint()[..],
            serde_json::json!(mapping.route.release.artifact_digest().as_bytes())
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(|_| Unavailable)?;
        tx.commit().await.map_err(|_| Unavailable)?;
        if rows.len() > 4096 {
            return Err(Denied);
        }
        rows.into_iter()
            .map(|r| {
                let boot = u32::try_from(r.boot)
                    .ok()
                    .and_then(NonZeroU32::new)
                    .ok_or(Denied)?;
                Ok((boot, u32::try_from(r.ring_sequence).map_err(|_| Denied)?))
            })
            .collect()
    }

    /// Select only the original bytes and current catalogue for this device.
    /// # Errors
    /// Deny missing telemetry rights, changed pins and non-batch identities.
    pub async fn load(
        pool: &'a PgPool,
        permit: &'a AdapterPermit<'a>,
        boot: NonZeroU32,
        sequence: u32,
    ) -> Result<Self, MqttAuthorizationError> {
        permit.output_topic(Norm::Telemetry)?;
        let mapping = permit.mapping();
        let route = &mapping.route.route;
        let id = Ring::Telemetry.message_id(
            &route.tenant_id,
            &route.device_asset_id,
            &mapping.org,
            &mapping.device.client_id,
            boot,
            sequence,
        )?;
        let mut tx = pool.begin().await.map_err(|_| Unavailable)?;
        PostgresCanroverCommit::lock_assignment(&mut tx, mapping, permit.registration()).await?;
        let row = sqlx::query!(
            r#"
            SELECT e.topic,
                e.stable_bytes,
                m.payload AS "publication!",
                d.body ->> 'cat' AS "catalogue!"
            FROM ingestion.canrover_events e
                JOIN ingestion.accepted_messages m USING (tenant_id, message_id, device_asset_id)
                JOIN ingestion.canrover_latest_decoded d USING (tenant_id, message_id)
            WHERE e.tenant_id = $1
                AND e.device_asset_id = $2
                AND e.message_id = $3
                AND e.org = $4
                AND e.did = $5
                AND e.channel_id = $6
                AND e.route_revision = $7
                AND e.authority = $8
                AND e.execution_sha256 = $9
                AND d.context -> 'artifact' = $10::jsonb
            "#,
            route.tenant_id.as_str(),
            route.device_asset_id.as_str(),
            id.as_str(),
            &mapping.org,
            &mapping.device.client_id,
            route.channel_id.as_str(),
            i64::from(route.revision.get()),
            mapping.authority.as_str(),
            &replay_fingerprint()[..],
            serde_json::json!(mapping.route.release.artifact_digest().as_bytes())
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Unavailable)?
        .ok_or(Denied)?;
        tx.commit().await.map_err(|_| Unavailable)?;
        Ok(Self {
            pool,
            permit,
            id,
            topic: row.topic,
            publication: row.publication,
            stable: row.stable_bytes,
            catalogue: row.catalogue,
        })
    }

    /// Winning authorized topic.
    pub fn topic(&self) -> &str {
        &self.topic
    }

    /// Exact first publication, including any recovery wrapper.
    pub fn publication(&self) -> &[u8] {
        &self.publication
    }

    /// Full original comparison input.
    pub fn stable(&self) -> &[u8] {
        &self.stable
    }

    /// Highest committed catalogue hash16 at selection.
    pub fn catalogue(&self) -> &str {
        &self.catalogue
    }

    /// Under the custody lock, use a fresh READ COMMITTED statement to
    /// select the previous interpretation and any better clock evidence.
    /// The callback may only project the verified turn. Return None to keep
    /// the current revision. Cancellation during commit requires a fresh retry.
    /// # Errors
    /// Reject a changed assignment or inconsistent projection. Retry a
    /// concurrent catalogue change or an uncertain transaction from load.
    pub async fn correct(
        &self,
        project: impl FnOnce(
            u32,
            CanroverInterpretation,
            Option<BatchTime>,
        ) -> Result<Option<CanroverInterpretation>, MqttAuthorizationError>,
    ) -> Result<u32, MqttAuthorizationError> {
        let mapping = self.permit.mapping();
        let tenant = mapping.route.route.tenant_id.as_str();
        let mut tx = self.pool.begin().await.map_err(|_| Unavailable)?;
        lock_device(&mut tx, mapping).await?;
        PostgresCanroverCommit::lock_assignment(&mut tx, mapping, self.permit.registration())
            .await?;
        let row = sqlx::query!(
            r#"
            SELECT d.rev AS "rev!",
                d.context AS "context!",
                d.body AS "body!",
                t.time_basis AS "basis?",
                t.t0 AS "t0?",
                t.lo,
                t.hi,
                t.anchor_sequence
            FROM ingestion.canrover_latest_decoded d
                JOIN ingestion.canrover_normalisations n USING (tenant_id, message_id)
                JOIN ingestion.canrover_events e USING (tenant_id, message_id)
                JOIN ingestion.accepted_messages m USING (tenant_id, message_id, device_asset_id)
                LEFT JOIN LATERAL ingestion.canrover_batch_time (e.tenant_id, e.device_asset_id, e.org, e.did, e.boot, e.clock_source, e.source_ms, e.clock_age_seconds, m.received_at_ms, p_provisioned => (n.context #>> '{resolution,basis,lo}')::bigint, p_offsets => ARRAY[n.frame_span_ms]) t ON TRUE
            WHERE d.tenant_id = $1
                AND d.message_id = $2
            "#,
            tenant,
            self.id.as_str()
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| Unavailable)?;
        let time = row
            .basis
            .as_deref()
            .map(|basis| {
                BatchTime::checked(
                    basis,
                    row.t0.ok_or(Denied)?,
                    row.anchor_sequence,
                    row.lo,
                    row.hi,
                )
            })
            .transpose()?;
        let current = u32::try_from(row.rev).map_err(|_| Denied)?;
        let prior = CanroverInterpretation {
            context: row.context,
            body: row.body,
        };
        let result = if let Some(projection) = project(current, prior, time)? {
            let next = row.rev.checked_add(1).ok_or(Denied)?;
            append(&mut tx, tenant, &self.id, next, projection).await?;
            u32::try_from(next).map_err(|_| Denied)?
        } else {
            current
        };
        tx.commit().await.map_err(|_| Unavailable)?;
        Ok(result)
    }
}

async fn append(
    db: &mut PgConnection,
    tenant: &str,
    id: &AcceptedMessageId,
    rev: i32,
    projection: CanroverInterpretation,
) -> Result<(), MqttAuthorizationError> {
    let written = sqlx::query_scalar!(
        r"
        INSERT INTO ingestion.canrover_corrections (
            tenant_id,
            message_id,
            rev,
            context,
            body)
        VALUES (
            $1,
            $2,
            $3,
            $4,
            $5)
        RETURNING tenant_id = $1
            AND message_id = $2
            AND rev = $3
            AND context = $4
            AND body = $5
        ",
        tenant,
        id.as_str(),
        rev,
        projection.context,
        projection.body
    )
    .fetch_optional(db)
    .await
    .map_err(
        |error| match error.as_database_error().and_then(|db| db.constraint()) {
            Some("ck_canrover_correction_anchor") => Denied,
            _ => Unavailable,
        },
    )?;
    if written.flatten() != Some(true) {
        return Err(Denied);
    }
    Ok(())
}
