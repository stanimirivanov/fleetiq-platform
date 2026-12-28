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
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum BatchTime {
    /// Direct device UTC, in Unix milliseconds.
    Device(u64),
    /// Boot-relative time resolved by the selected E sequence.
    Anchored {
        /// UTC base, in Unix milliseconds.
        t0: u64,
        /// Anchor event sequence.
        witness: u32,
    },
    /// Bounded estimate. All three values are Unix milliseconds.
    Estimated {
        /// Base adjusted to fit the complete frame list.
        t0: u64,
        /// Earliest possible base.
        lo: u64,
        /// Latest possible frame.
        hi: u64,
    },
}

struct StoredTurn {
    publication: Vec<u8>,
    topic: String,
    qos: i16,
    context: String,
    last_event: Option<i64>,
    channel_id: String,
    route_revision: i64,
    authority: String,
    execution_sha256: Vec<u8>,
}

/// One immutable first turn, in commit order within this assignment.
pub struct PriorTurn {
    publication: Vec<u8>,
    topic: String,
    qos: u8,
    context: String,
    last_event: Option<i64>,
}

impl StoredTurn {
    fn verify(self, mapping: &Mapping) -> Result<PriorTurn, MqttAuthorizationError> {
        let route = &mapping.route.route;
        if self.channel_id != route.channel_id.as_str()
            || self.route_revision != i64::from(route.revision.get())
            || self.authority != mapping.authority.as_str()
            || self.execution_sha256 != fleetiq_protocol_sdk::replay_wire::replay_fingerprint()
            || !matches!(self.qos, 0 | 1)
        {
            return Err(Denied);
        }
        Ok(PriorTurn {
            publication: self.publication,
            topic: self.topic,
            qos: u8::try_from(self.qos).map_err(|_| Denied)?,
            context: self.context,
            last_event: self.last_event,
        })
    }
}

impl PriorTurn {
    /// Exact winning publication, including the wrapper on recovery.
    pub fn publication(&self) -> &[u8] {
        &self.publication
    }
    /// Original authorized topic.
    pub fn topic(&self) -> &str {
        &self.topic
    }
    /// Original delivery quality.
    pub fn qos(&self) -> u8 {
        self.qos
    }
    /// Versioned host evidence for equipment replay.
    pub fn context(&self) -> &str {
        &self.context
    }
    /// Last allocated normaliser event instant in Unix milliseconds.
    pub fn last_event(&self) -> Option<i64> {
        self.last_event
    }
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
    context: Value,
    equipment: Value,
    revision: Option<Value>,
    messages: Vec<Value>,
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
        let time = if kind == RecordDisposition::Batch {
            Some(self.resolve(db, mapping, record).await?)
        } else {
            None
        };
        let prior = history(db, mapping).await?;
        let snapshots = CanroverSnapshots::latest(db, mapping).await?;
        let turn = (self.evaluate)(CanroverContext {
            prior,
            snapshots,
            time,
        })?;
        turn.append(db, tenant, record.id.as_str()).await
    }

    async fn resolve(
        &self,
        db: &mut PgConnection,
        mapping: &Mapping,
        record: &BootPublication<'_>,
    ) -> Result<BatchTime, MqttAuthorizationError> {
        let time = record.time.ok_or(Denied)?;
        let t = sqlx::query!(
            r#"
                SELECT time_basis AS "basis!",
                    t0 AS "t0!",
                    lo,
                    hi,
                    anchor_sequence
                FROM ingestion.canrover_batch_time ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
                "#,
            mapping.route.route.tenant_id.as_str(),
            mapping.route.route.device_asset_id.as_str(),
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
        BatchTime::checked(&t.basis, t.t0, t.anchor_sequence, t.lo, t.hi)
    }
}

impl BatchTime {
    pub(super) fn checked(
        basis: &str,
        base: i64,
        anchor_sequence: Option<i64>,
        lo: Option<i64>,
        hi: Option<i64>,
    ) -> Result<Self, MqttAuthorizationError> {
        let unsigned = |n| u64::try_from(n).map_err(|_| Denied);
        let t0 = unsigned(base)?;
        match (basis, anchor_sequence, lo, hi) {
            ("utc", None, None, None) => Ok(BatchTime::Device(t0)),
            ("anchored", Some(anchor), None, None) => Ok(BatchTime::Anchored {
                t0,
                witness: u32::try_from(anchor).map_err(|_| Denied)?,
            }),
            ("est", None, Some(lo), Some(hi)) if lo <= base && base <= hi => {
                Ok(BatchTime::Estimated {
                    t0,
                    lo: unsigned(lo)?,
                    hi: unsigned(hi)?,
                })
            }
            _ => Err(Denied),
        }
    }
}

async fn history(
    db: &mut PgConnection,
    mapping: &Mapping,
) -> Result<Vec<PriorTurn>, MqttAuthorizationError> {
    let route = &mapping.route.route;
    let prior = sqlx::query_as!(
        StoredTurn,
        r#"
            SELECT m.payload AS "publication!",
                e.topic,
                e.qos,
                e.channel_id,
                e.route_revision,
                e.authority,
                e.execution_sha256,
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
        route.tenant_id.as_str(),
        route.device_asset_id.as_str(),
        &mapping.org,
        &mapping.device.client_id
    )
    .fetch_all(&mut *db)
    .await
    .map_err(|_| Unavailable)?;
    if prior.len() >= 4096 {
        return Err(Denied);
    }
    prior.into_iter().map(|row| row.verify(mapping)).collect()
}

impl CanroverTurn {
    /// Seal a version 1 host projection before staging the transaction.
    /// # Errors
    /// Denies incomplete or unordered messages. The database separately
    /// checks the evidence against the original winning record.
    pub fn new(
        context: Value,
        equipment: Value,
        revision: Option<Value>,
        messages: Vec<Value>,
    ) -> Result<Self, MqttAuthorizationError> {
        if !context
            .pointer("/worker/turn")
            .is_some_and(Value::is_object)
            || !equipment.is_array()
            || revision.as_ref().is_some_and(|r| {
                r.get("mt").and_then(Value::as_str) != Some("tlm") || Some(r) != messages.first()
            })
        {
            return Err(Denied);
        }
        let mut events = false;
        for message in messages.iter().skip(usize::from(revision.is_some())) {
            match message.get("mt").and_then(Value::as_str) {
                Some("alm") if !events => {}
                Some("evt") => events = true,
                _ => return Err(Denied),
            }
        }
        Ok(Self {
            context,
            equipment,
            revision,
            messages,
        })
    }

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
