//! First T decisions share the original arbiter and the device lock. Load
//! immutable replay inputs only after winning, never for a journal retry.
use super::{BootPublication, CanroverSnapshots, RecordDisposition};
use fleetiq_domain::UnixTimeMillis;
use fleetiq_ingestion::mqtt::{
    MqttAuthorizationError::{self, Denied, Unavailable},
    canrover::Mapping,
};
use serde_json::Value;
use sqlx::PgConnection;
use std::fmt;

/// Trusted host computation inside a first-writer transaction. No I/O.
pub struct CanroverPlan<'a, F = fn(CanroverContext) -> Result<CanroverTurn, MqttAuthorizationError>>
{
    /// Original commissioning instant, for an unanchored first boot.
    pub provisioned: UnixTimeMillis,
    /// Original frame offsets in wire order.
    pub offsets: &'a [i64],
    /// Evaluate only verified evidence under the device lock.
    pub evaluate: F,
}

/// One selection from the boot clock snapshot.
#[derive(Debug)]
pub struct BatchTime {
    /// Selected UTC base in Unix milliseconds.
    pub t0: i64,
    /// Selected E witness, if anchored.
    pub anchor: Option<i64>,
    /// Both bounds in Unix milliseconds, if estimated.
    pub bounds: Option<(i64, i64)>,
}

/// One immutable first turn, in commit order within this device.
pub struct PriorTurn {
    /// Exact winner, including the wrapper on recovery.
    pub publication: Vec<u8>,
    /// Original topic.
    pub topic: String,
    /// Original delivery quality.
    pub qos: i16,
    /// Versioned host evidence for equipment replay.
    pub context: String,
    /// Last allocated normaliser event instant in Unix milliseconds.
    pub last_event: Option<i64>,
}

/// Immutable replay inputs, commissioned snapshots and the new clock choice.
#[derive(Debug)]
pub struct CanroverContext {
    /// Bounded device history, excluding this turn.
    pub prior: Vec<PriorTurn>,
    /// Applicable status and metadata.
    pub snapshots: CanroverSnapshots,
    /// Absent only for a diagnostic.
    pub time: Option<BatchTime>,
}

/// Host-verified version 1 projections. No broker or receipt authority.
pub struct CanroverTurn {
    /// Inputs sufficient to restore the equipment timeline in commit order.
    pub context: Value,
    /// Open conditions after this turn.
    pub equipment: Value,
    /// Exact first revision, absent for a diagnostic.
    pub revision: Option<Value>,
    /// All messages in publication order, including the first revision.
    pub messages: Vec<Value>,
}

impl<F> fmt::Debug for CanroverPlan<'_, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CanroverPlan").finish_non_exhaustive()
    }
}
impl fmt::Debug for PriorTurn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PriorTurn").finish_non_exhaustive()
    }
}
impl fmt::Debug for CanroverTurn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CanroverTurn").finish_non_exhaustive()
    }
}

impl<F> CanroverPlan<'_, F>
where
    F: FnOnce(CanroverContext) -> Result<CanroverTurn, MqttAuthorizationError>,
{
    pub(super) async fn apply(
        self,
        db: &mut PgConnection,
        mapping: &Mapping,
        record: &BootPublication<'_>,
        kind: RecordDisposition,
    ) -> Result<(), MqttAuthorizationError> {
        let route = &mapping.route.route;
        let tenant = route.tenant_id.as_str();
        let device = route.device_asset_id.as_str();
        let time = if kind == RecordDisposition::Batch {
            let time = record.time.ok_or(Denied)?;
            let t = sqlx::query!(
                r#"
                SELECT t0 AS "t0!",
                    lo,
                    hi,
                    anchor_sequence
                FROM ingestion.canrover_batch_time ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
                "#,
                tenant,
                device,
                &mapping.org,
                &mapping.device.client_id,
                i64::from(record.boot.get()),
                time.clock,
                time.source_ms,
                time.age.map(i64::from),
                record.received.get(),
                self.provisioned.get(),
                self.offsets
            )
            .fetch_optional(&mut *db)
            .await
            .map_err(|_| Unavailable)?
            .ok_or(Denied)?;
            Some(BatchTime {
                t0: t.t0,
                anchor: t.anchor_sequence,
                bounds: t.lo.zip(t.hi),
            })
        } else {
            None
        };
        let prior = sqlx::query_as!(
            PriorTurn,
            r#"
            SELECT m.payload AS "publication!",
                e.topic,
                e.qos,
                n.context::text AS "context!",
                (
                    SELECT max((o.body ->> 't')::bigint)
                    FROM ingestion.canrover_outbox o
                    WHERE o.tenant_id = n.tenant_id
                        AND o.message_id = n.message_id
                        AND o.kind = 'evt') AS "last_event?"
            FROM ingestion.canrover_events e
                JOIN ingestion.accepted_messages m USING (tenant_id, message_id, device_asset_id)
                JOIN ingestion.canrover_normalisations n USING (tenant_id, message_id)
            WHERE e.tenant_id = $1
                AND e.device_asset_id = $2
                AND e.org = $3
                AND e.did = $4
            ORDER BY n.turn_id
            LIMIT 4096
            "#,
            tenant,
            device,
            &mapping.org,
            &mapping.device.client_id
        )
        .fetch_all(&mut *db)
        .await
        .map_err(|_| Unavailable)?;
        if prior.len() >= 4096 {
            return Err(Denied);
        }
        let snapshots = CanroverSnapshots::latest(db, mapping).await?;
        let turn = (self.evaluate)(CanroverContext {
            prior,
            snapshots,
            time,
        })?;
        turn.append(db, tenant, record.id.as_str()).await
    }
}

impl CanroverTurn {
    async fn append(
        self,
        db: &mut PgConnection,
        tenant: &str,
        id: &str,
    ) -> Result<(), MqttAuthorizationError> {
        let count = i32::try_from(self.messages.len()).map_err(|_| Denied)?;
        let context = self.context.to_string();
        let equipment = self.equipment.to_string();
        let revision = self.revision.map(|value| value.to_string());
        let inserted = sqlx::query_scalar!(
            r"
            INSERT INTO ingestion.canrover_normalisations (
                tenant_id,
                message_id,
                catalogue,
                context,
                equipment,
                revision,
                message_count)
            VALUES (
                $1,
                $2,
                '778f39368af46d84',
                $3 ::text::jsonb,
                $4 ::text::jsonb,
                $5 ::text::jsonb,
                $6)
            RETURNING tenant_id = $1
                AND message_id = $2
                AND context = $3 ::text::jsonb
                AND equipment = $4 ::text::jsonb
                AND revision IS NOT DISTINCT FROM $5 ::text::jsonb
                AND message_count = $6
            ",
            tenant,
            id,
            context,
            equipment,
            revision,
            count
        )
        .fetch_optional(&mut *db)
        .await
        .map_err(|_| Unavailable)?;
        if inserted.flatten() != Some(true) {
            return Err(Denied);
        }
        let messages = Value::Array(self.messages).to_string();
        let written = sqlx::query_scalar!(
            r#"
            WITH proposed AS (
                SELECT body,
                    (n - 1)::integer AS ordinal
                FROM jsonb_array_elements($3::text::jsonb)
                    WITH ORDINALITY AS input (body, n)
            ), written AS (
            INSERT INTO ingestion.canrover_outbox (
            tenant_id, message_id, ordinal, kind, body)
            SELECT $1,
                $2,
                ordinal,
                body ->> 'mt',
                body
            FROM proposed
            ORDER BY ordinal
            RETURNING *
            )
            SELECT count(*) AS "matches!"
            FROM written w
                JOIN proposed p USING (ordinal,
                    body)
            WHERE w.tenant_id = $1
                AND w.message_id = $2
                AND w.kind = p.body ->> 'mt'
            "#,
            tenant,
            id,
            messages
        )
        .fetch_one(db)
        .await
        .map_err(|_| Unavailable)?;
        if written != i64::from(count) {
            return Err(Denied);
        }
        Ok(())
    }
}
