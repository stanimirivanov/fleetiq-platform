//! A boot is already decoded and needs application delivery, not a second
//! decoder queue. The original route revision pins the successful admission.
use super::{DamagedEvent, PostgresCanroverCommit, canrover_quarantine::Reason};
use fleetiq_domain::UnixTimeMillis;
use fleetiq_ingestion::mqtt::{
    MqttAuthorizationError::{self, Denied, Unavailable},
    canrover::{Candidate, Mapping},
};
use fleetiq_protocol_sdk::replay_wire::replay_fingerprint;
use fleetiq_telemetry::AcceptedMessageId;
use sqlx::{PgConnection, PgPool};
use std::{fmt, num::NonZeroU32};

/// Host-verified event identity and comparison bytes. Only a successful
/// isolated boot turn can propose acceptance.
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

/// A terminal disposition, effective only after the outer commit succeeds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BootOutcome {
    /// Complete boot event and pending application delivery.
    Accepted,
    /// Permanent rejection or divergent copy with pending operator alert.
    Quarantined,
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
        let mut tx = pool.begin().await.map_err(|_| Unavailable)?;
        let tenant = mapping.route.route.tenant_id.as_str();
        let inserted = match proposed {
            Some(outcome) => self.claim(&mut tx, tenant, outcome).await?,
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
            match proposed.ok_or(Denied)? {
                BootOutcome::Accepted => {
                    if !self.reserve(&mut tx, mapping).await? {
                        return Err(Denied);
                    }
                    self.insert(&mut tx, mapping, &topic).await?;
                }
                BootOutcome::Quarantined => {
                    copy.insert(&mut tx, candidate, Reason::InvalidBoot(self.id))
                        .await?;
                }
            }
        }
        let winner = self.winner(&mut tx, mapping, &topic).await?;
        if !verify(&winner.payload, winner.history, &winner.stable)
            || (inserted
                && (winner.received != self.received.get()
                    || winner.payload != self.payload
                    || winner.history.is_some_and(|h| h != self.history)
                    || winner
                        .execution
                        .is_some_and(|hash| hash != replay_fingerprint())))
        {
            return Err(Denied);
        }
        let same = winner.stable == self.stable;
        let outcome = if same {
            let proposed = proposed.ok_or(Denied)?;
            if winner.history.is_some() != (proposed == BootOutcome::Accepted) {
                return Err(Denied);
            }
            if !inserted && proposed == BootOutcome::Quarantined {
                copy.insert(&mut tx, candidate, Reason::Repeat(self.id))
                    .await?;
            }
            proposed
        } else {
            if inserted {
                return Err(Denied);
            }
            copy.insert(&mut tx, candidate, Reason::Conflict(self.id))
                .await?;
            BootOutcome::Quarantined
        };
        Ok((PostgresCanroverCommit::new(tx), outcome))
    }

    async fn winner(
        &self,
        db: &mut PgConnection,
        mapping: &Mapping,
        topic: &str,
    ) -> Result<Winner, MqttAuthorizationError> {
        let route = &mapping.route.route;
        sqlx::query_as!(
            Winner,
            r#"
            SELECT m.payload AS "payload!",
                m.received_at_ms AS "received!",
                e.history AS "history?",
                e.execution_sha256 AS "execution?",
                e.stable_bytes AS "stable!"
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
                q.stable_bytes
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
                AND q.topic = $11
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
            topic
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

struct Winner {
    payload: Vec<u8>,
    stable: Vec<u8>,
    received: i64,
    history: Option<bool>,
    execution: Option<Vec<u8>>,
}
