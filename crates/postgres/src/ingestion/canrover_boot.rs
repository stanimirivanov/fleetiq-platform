//! Validated events, device alarms and diagnostics need application delivery without a second
//! decoder queue. The original route revision pins the successful admission.
use super::{DamagedEvent, PermanentFailure, PostgresCanroverCommit, canrover_quarantine::Reason};
use fleetiq_domain::UnixTimeMillis;
use fleetiq_ingestion::mqtt::{
    MqttAuthorizationError::{self, Denied, Unavailable},
    canrover::{Candidate, Mapping, Ring},
};
use fleetiq_protocol_sdk::replay_wire::replay_fingerprint;
use fleetiq_telemetry::AcceptedMessageId;
use sqlx::{PgConnection, PgPool};
use std::{fmt, num::NonZeroU32};

/// Host-verified record identity and comparison bytes. Only a successful
/// isolated application turn can propose acceptance.
pub struct BootPublication<'a> {
    /// Caller-assigned v1 record identity under the commissioned scope.
    pub id: &'a AcceptedMessageId,
    /// Original creating boot.
    pub boot: NonZeroU32,
    /// Sequence within the original event or telemetry ring.
    pub sequence: u32,
    /// Host arrival time of this delivery.
    pub received: UnixTimeMillis,
    /// Exact inbound publication.
    pub payload: &'a [u8],
    /// Original backlog flag, false for recovery.
    pub history: bool,
    /// Complete stable comparison bytes, including opaque recovery content.
    pub stable: &'a [u8],
    /// Required for accepted input. Quarantine cannot supply timing.
    pub time: Option<CanroverTime<'a>>,
}

/// Validated FMS §4.7 evidence from one admitted device record.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct CanroverTime<'a> {
    /// Original clock source, including `none`.
    pub clock: &'a str,
    /// UTC Unix milliseconds or unsigned milliseconds since boot.
    pub source_ms: i64,
    /// Age since synchronization in seconds, absent before sync.
    pub age: Option<u32>,
    /// Same-boot correspondence (monotonic milliseconds, UTC milliseconds).
    pub anchor: Option<(u32, i64)>,
    /// First publication only. Recovery carries no publication time.
    pub published_ms: Option<i64>,
}

impl fmt::Debug for CanroverTime<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CanroverTime").finish_non_exhaustive()
    }
}

impl fmt::Debug for BootPublication<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BootPublication").finish_non_exhaustive()
    }
}

/// A terminal disposition, effective only after the outer commit succeeds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BootOutcome {
    /// Complete event, device alarm or diagnostic and pending application delivery.
    Accepted,
    /// Permanent rejection or divergent copy with pending operator alert.
    Quarantined,
}

/// Complete first result to verify against immutable evidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordDisposition {
    /// Validated event or diagnostic with one pending application handoff.
    Accepted,
    /// Verified device alarm with the same handoff, including inside recovery.
    AcceptedAlarm,
    /// An accepted E event reporting a reset of the named ring.
    Reset(Ring),
    /// An accepted E event confirming the affected ring's drop envelope.
    Dropped {
        /// Affected queue.
        ring: Ring,
        /// First covered position.
        first: u32,
        /// Last covered position, inclusive.
        last: u32,
        /// Actual drops, potentially fewer than the covered positions.
        records: u32,
        /// Stuck subset of the actual drops.
        stuck: u32,
    },
    /// Damaged content with a pending operator alert.
    Quarantined(PermanentFailure),
}

impl RecordDisposition {
    /// All accepted kinds require a successful isolated application turn.
    #[must_use]
    pub const fn accepted(self) -> bool {
        matches!(self.outcome(), BootOutcome::Accepted)
    }

    const fn outcome(self) -> BootOutcome {
        match self {
            Self::Quarantined(_) => BootOutcome::Quarantined,
            Self::Accepted | Self::AcceptedAlarm | Self::Reset(_) | Self::Dropped { .. } => {
                BootOutcome::Accepted
            }
        }
    }

    fn reason(self) -> &'static str {
        match self {
            Self::Quarantined(failure) => failure.reason(),
            Self::Accepted | Self::AcceptedAlarm | Self::Reset(_) | Self::Dropped { .. } => {
                "accepted"
            }
        }
    }

    fn queue(self) -> QueueFields<'static> {
        match self {
            Self::Reset(ring) => QueueFields {
                ring: Some(ring.tag()),
                ..QueueFields::default()
            },
            Self::Dropped {
                ring,
                first,
                last,
                records,
                stuck,
            } => QueueFields {
                ring: Some(ring.tag()),
                first: Some(i64::from(first)),
                last: Some(i64::from(last)),
                records: Some(i64::from(records)),
                stuck: Some(i64::from(stuck)),
            },
            Self::Accepted | Self::AcceptedAlarm | Self::Quarantined(_) => QueueFields::default(),
        }
    }
}

#[derive(Default, Eq, PartialEq)]
struct QueueFields<'a> {
    ring: Option<&'a str>,
    first: Option<i64>,
    last: Option<i64>,
    records: Option<i64>,
    stuck: Option<i64>,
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
        let (tx, outcome) = self
            .stage_delivery(
                pool,
                candidate,
                Some(BootOutcome::Accepted),
                |bytes, history, stable| {
                    stable == self.stable && history.is_some_and(|h| matches_original(bytes, h))
                },
            )
            .await?;
        if outcome != BootOutcome::Accepted {
            return Err(Denied);
        }
        Ok(tx)
    }

    /// Compete for the first disposition, then verify the entire winner under a
    /// fresh snapshot. The host revalidates the original publication against
    /// its own stable bytes and accepted history flag (absent for quarantine).
    /// With no proposed outcome, only a conflict with an existing winner
    /// may be staged. Commit with the same candidate before using the result.
    /// # Errors
    /// Denies incomplete or inconsistent evidence. Drop rolls back all writes.
    pub async fn stage_delivery(
        &self,
        pool: &PgPool,
        candidate: &Candidate,
        proposed: Option<BootOutcome>,
        verify: impl FnOnce(&[u8], Option<bool>, &[u8]) -> bool,
    ) -> Result<(PostgresCanroverCommit, BootOutcome), MqttAuthorizationError> {
        let mapping = candidate.mapping();
        let topic = format!(
            "fms/v1/{}/dev/{}/evt",
            mapping.org, mapping.device.client_id
        );
        if candidate.topic() != topic {
            return Err(Denied);
        }
        let proposal = proposed.map(|outcome| match outcome {
            BootOutcome::Accepted => RecordDisposition::Accepted,
            BootOutcome::Quarantined => {
                RecordDisposition::Quarantined(PermanentFailure::InvalidBoot)
            }
        });
        self.stage_record(
            pool,
            candidate,
            Ring::Event,
            proposal,
            |_, bytes, history, stable, _| {
                verify(bytes, history, stable).then_some(if history.is_some() {
                    RecordDisposition::Accepted
                } else {
                    RecordDisposition::Quarantined(PermanentFailure::InvalidBoot)
                })
            },
        )
        .await
    }

    /// Compete across delivery topics. Revalidate the winner on its own
    /// topic, even when the new copy used a different wrapper. Stored bytes
    /// and stable maps have distinct meanings even if byte-identical.
    /// # Errors
    /// Denies inconsistent evidence and unsupported new records. Only the
    /// same candidate's confirmed outer commit permits a live response.
    pub async fn stage_record(
        &self,
        pool: &PgPool,
        candidate: &Candidate,
        ring: Ring,
        proposed: Option<RecordDisposition>,
        verify: impl FnOnce(
            &str,
            &[u8],
            Option<bool>,
            &[u8],
            Option<CanroverTime<'_>>,
        ) -> Option<RecordDisposition>,
    ) -> Result<(PostgresCanroverCommit, BootOutcome), MqttAuthorizationError> {
        let mapping = candidate.mapping();
        let topic = candidate.topic();
        if !(topic.ends_with("/recover")
            || (ring == Ring::Event && (topic.ends_with("/evt") || topic.ends_with("/alm")))
            || (ring == Ring::Telemetry && topic.ends_with("/diag")))
        {
            return Err(Denied);
        }
        let mut tx = pool.begin().await.map_err(|_| Unavailable)?;
        let tenant = mapping.route.route.tenant_id.as_str();
        let inserted = match proposed {
            Some(disposition) => self.claim(&mut tx, tenant, disposition.outcome()).await?,
            None => false,
        };
        let copy = DamagedEvent {
            received: self.received,
            payload: self.payload,
            boot: Some(self.boot),
            sequence: Some(self.sequence),
            stable: Some(self.stable),
        };
        if inserted {
            // Claim the original key first so competing copies still wait
            // for its outcome. Status never waits on an uncommitted key.
            super::canrover_state::lock_device(&mut tx, mapping).await?;
            match proposed.ok_or(Denied)? {
                kind @ (RecordDisposition::Accepted
                | RecordDisposition::AcceptedAlarm
                | RecordDisposition::Reset(_)
                | RecordDisposition::Dropped { .. }) => {
                    if !self.reserve(&mut tx, mapping).await? {
                        return Err(Denied);
                    }
                    self.insert(&mut tx, mapping, topic, ring, kind).await?;
                }
                RecordDisposition::Quarantined(failure) => {
                    copy.insert(
                        &mut tx,
                        candidate,
                        Reason::First(self.id, failure),
                        Some(ring),
                    )
                    .await?;
                }
            }
        }
        let winner = self.winner(&mut tx, mapping, ring).await?;
        let time = winner.time()?;
        let first = verify(
            &winner.topic,
            &winner.payload,
            winner.history,
            &winner.stable,
            time,
        )
        .ok_or(Denied)?;
        if first.reason() != winner.reason
            || first.accepted() != winner.history.is_some()
            // The outer recovery topic cannot establish the original kind.
            // Recheck the committed projection even for a conflicting retry.
            || winner.device_alarm != winner.history.map(|_| first == RecordDisposition::AcceptedAlarm)
            || winner.queue() != first.queue()
            || (inserted
                && (time != self.time
                    || winner.topic != topic
                    || winner.received != self.received.get()
                    || winner.payload != self.payload
                    || winner.history.is_some_and(|h| h != self.history)
                    || winner
                        .execution
                        .is_some_and(|hash| hash != replay_fingerprint())))
        {
            return Err(Denied);
        }
        let stored = Some(RecordDisposition::Quarantined(PermanentFailure::Stored));
        let same = winner.stable == self.stable && (Some(first) == stored) == (proposed == stored);
        let outcome = if same {
            let proposed = proposed.ok_or(Denied)?;
            if first != proposed {
                return Err(Denied);
            }
            if !inserted && proposed.outcome() == BootOutcome::Quarantined {
                copy.insert(&mut tx, candidate, Reason::Repeat(self.id), Some(ring))
                    .await?;
            }
            proposed.outcome()
        } else {
            if inserted {
                return Err(Denied);
            }
            copy.insert(&mut tx, candidate, Reason::Conflict(self.id), Some(ring))
                .await?;
            BootOutcome::Quarantined
        };
        Ok((PostgresCanroverCommit::new(tx), outcome))
    }

    async fn winner(
        &self,
        db: &mut PgConnection,
        mapping: &Mapping,
        ring: Ring,
    ) -> Result<Winner, MqttAuthorizationError> {
        let route = &mapping.route.route;
        sqlx::query_as!(
            Winner,
            r#"
            SELECT m.payload AS "payload!",
                m.received_at_ms AS "received!",
                e.history AS "history?",
                e.device_alarm AS "device_alarm?",
                e.report_ring AS "report_ring?",
                e.drop_from AS "drop_from?",
                e.drop_to AS "drop_to?",
                e.drop_records AS "drop_records?",
                e.drop_stuck AS "drop_stuck?",
                e.clock_source AS "clock_source?",
                e.source_ms AS "source_ms?",
                e.clock_age_seconds AS "clock_age_seconds?",
                e.anchor_m AS "anchor_m?",
                e.anchor_t AS "anchor_t?",
                e.published_at_ms AS "published_at_ms?",
                e.execution_sha256 AS "execution?",
                e.stable_bytes AS "stable!",
                e.topic AS "topic!",
                e.outcome AS "reason!"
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
                AND e.boot = $9
                AND e.ring_sequence = $10
                AND e.ring = $11
                AND e.qos = 1
                AND e.outcome = 'accepted'
                AND e.execution_policy = 1
                AND w.status = 'pending'
                AND m.protocol_package_id = 'canrover.fms'
                AND m.protocol_package_version = '1'
            UNION ALL
            SELECT q.payload,
                q.received_at_ms,
                NULL,
                NULL,
                NULL,
                NULL,
                NULL,
                NULL,
                NULL,
                NULL,
                NULL,
                NULL,
                NULL,
                NULL,
                NULL,
                NULL,
                q.stable_bytes,
                q.topic,
                q.reason
            FROM ingestion.canrover_quarantine q
                JOIN ingestion.canrover_operator_alerts a USING (tenant_id, delivery_id)
            WHERE q.tenant_id = $1
                AND q.first_message_id = $2
                AND q.device_asset_id = $3
                AND q.channel_id = $4
                AND q.route_revision = $5
                AND q.authority = $6
                AND q.org = $7
                AND q.did = $8
                AND q.boot = $9
                AND q.ring_sequence = $10
                AND q.ring = $11
                AND a.status = 'pending'
                AND NOT EXISTS (
                    SELECT 1
                    FROM ingestion.accepted_messages
                    WHERE tenant_id = $1
                        AND message_id = $2)
            "#,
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
            ring.tag()
        )
        .fetch_optional(db)
        .await
        .map_err(|_| Unavailable)?
        .ok_or(Denied)
    }

    // All unique arbiters resolve to the same tenant and original record.
    // Wait here, then read the complete winner in a fresh statement.
    async fn claim(
        &self,
        db: &mut PgConnection,
        tenant: &str,
        outcome: BootOutcome,
    ) -> Result<bool, MqttAuthorizationError> {
        let outcome = match outcome {
            BootOutcome::Accepted => "accepted",
            BootOutcome::Quarantined => "quarantined",
        };
        Ok(sqlx::query!(
            r"
            INSERT INTO ingestion.canrover_outcomes (
                tenant_id,
                message_id,
                outcome)
            VALUES (
                $1,
                $2,
                $3)
            ON CONFLICT
                DO NOTHING
            ",
            tenant,
            self.id.as_str(),
            outcome
        )
        .execute(db)
        .await
        .map_err(|_| Unavailable)?
        .rows_affected()
            == 1)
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
        ring: Ring,
        kind: RecordDisposition,
    ) -> Result<(), MqttAuthorizationError> {
        let route = &mapping.route.route;
        let queue = kind.queue();
        let time = self.time.ok_or(Denied)?;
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
                    device_alarm,
                    report_ring,
                    drop_from,
                    drop_to,
                    drop_records,
                    drop_stuck,
                    clock_source,
                    source_ms,
                    clock_age_seconds,
                    anchor_m,
                    anchor_t,
                    published_at_ms,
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
                    $15,
                    $9,
                    $10,
                    $11,
                    1,
                    $12,
                    $13,
                    1,
                    $14,
                    $16,
                    $17,
                    $18,
                    $19,
                    $20,
                    $21,
                    $22,
                    $23,
                    $24,
                    $25,
                    $26,
                    $27,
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
            execution.as_slice(),
            ring.tag(),
            kind == RecordDisposition::AcceptedAlarm,
            queue.ring,
            queue.first,
            queue.last,
            queue.records,
            queue.stuck,
            time.clock,
            time.source_ms,
            time.age.map(i64::from),
            time.anchor.map(|(m, _)| i64::from(m)),
            time.anchor.map(|(_, t)| t),
            time.published_ms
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

struct Winner {
    topic: String,
    reason: String,
    payload: Vec<u8>,
    stable: Vec<u8>,
    received: i64,
    history: Option<bool>,
    device_alarm: Option<bool>,
    report_ring: Option<String>,
    drop_from: Option<i64>,
    drop_to: Option<i64>,
    drop_records: Option<i64>,
    drop_stuck: Option<i64>,
    clock_source: Option<String>,
    source_ms: Option<i64>,
    clock_age_seconds: Option<i64>,
    anchor_m: Option<i64>,
    anchor_t: Option<i64>,
    published_at_ms: Option<i64>,
    execution: Option<Vec<u8>>,
}

impl Winner {
    fn time(&self) -> Result<Option<CanroverTime<'_>>, MqttAuthorizationError> {
        // Quarantine and pre-0070 winners have no projected clock. They
        // retain their original evidence and receipt checks on upgrade.
        if self.clock_source.is_none() {
            return Ok(None);
        }
        let unsigned = |value| u32::try_from(value).map_err(|_| Denied);
        Ok(Some(CanroverTime {
            clock: self.clock_source.as_deref().ok_or(Denied)?,
            source_ms: self.source_ms.ok_or(Denied)?,
            age: self.clock_age_seconds.map(unsigned).transpose()?,
            anchor: self.anchor_m.map(unsigned).transpose()?.zip(self.anchor_t),
            published_ms: self.published_at_ms,
        }))
    }

    fn queue(&self) -> QueueFields<'_> {
        QueueFields {
            ring: self.report_ring.as_deref(),
            first: self.drop_from,
            last: self.drop_to,
            records: self.drop_records,
            stuck: self.drop_stuck,
        }
    }
}
