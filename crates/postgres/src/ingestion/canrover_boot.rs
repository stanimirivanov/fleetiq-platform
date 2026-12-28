//! Validated events, device alarms and diagnostics need application delivery without a second
//! decoder queue. The original route revision pins the successful admission.
use super::{
    CanroverContext, CanroverPlan, CanroverTurn, DamagedEvent, PermanentFailure,
    PostgresCanroverCommit, canrover_quarantine::Reason,
};
use crate::error::{PostgresRepositoryError, corrupt};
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

impl BootOutcome {
    pub(super) const fn persisted_name(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Quarantined => "quarantined",
        }
    }

    pub(super) fn from_persisted(
        name: &str,
        field: &'static str,
    ) -> Result<Self, PostgresRepositoryError> {
        match name {
            "accepted" => Ok(Self::Accepted),
            "quarantined" => Ok(Self::Quarantined),
            _ => Err(corrupt(field, "invalid terminal outcome")),
        }
    }
}

/// Complete first result to verify against immutable evidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordDisposition {
    /// Validated event or diagnostic with one pending application handoff.
    Accepted,
    /// Verified battery batch, requiring a normaliser turn instead of application work.
    Batch,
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
            Self::Batch
            | Self::Accepted
            | Self::AcceptedAlarm
            | Self::Reset(_)
            | Self::Dropped { .. } => BootOutcome::Accepted,
        }
    }

    fn reason(self) -> &'static str {
        match self {
            Self::Quarantined(failure) => failure.reason(),
            Self::Batch
            | Self::Accepted
            | Self::AcceptedAlarm
            | Self::Reset(_)
            | Self::Dropped { .. } => BootOutcome::Accepted.persisted_name(),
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
            Self::Batch | Self::Accepted | Self::AcceptedAlarm | Self::Quarantined(_) => {
                QueueFields::default()
            }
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
    /// The host must verify the original bytes, history and any stored
    /// timing projection. Pre-0070 winners have no projected clock.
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
        matches_original: impl FnOnce(&[u8], bool, Option<CanroverTime<'_>>) -> bool,
    ) -> Result<PostgresCanroverCommit, MqttAuthorizationError> {
        let (tx, outcome) = self
            .stage_delivery(
                pool,
                candidate,
                Some(BootOutcome::Accepted),
                |bytes, history, stable, time| {
                    stable == self.stable
                        && history.is_some_and(|h| matches_original(bytes, h, time))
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
    /// its own stable bytes, accepted history flag and clock projection.
    /// Quarantine has neither flag nor time. Legacy events lack only time.
    /// With no proposed outcome, only a conflict with an existing winner
    /// may be staged. Commit with the same candidate before using the result.
    /// # Errors
    /// Denies incomplete or inconsistent evidence. Drop rolls back all writes.
    pub async fn stage_delivery(
        &self,
        pool: &PgPool,
        candidate: &Candidate,
        proposed: Option<BootOutcome>,
        verify: impl FnOnce(&[u8], Option<bool>, &[u8], Option<CanroverTime<'_>>) -> bool,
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
            |_, bytes, history, stable, time| {
                verify(bytes, history, stable, time).then_some(if history.is_some() {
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
    /// Verify any stored timing against the winner's own publication.
    /// Quarantine and pre-0070 events have no projected clock.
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
        self.stage_with_normaliser(
            pool,
            candidate,
            ring,
            proposed,
            verify,
            None::<CanroverPlan<'_>>,
        )
        .await
    }

    /// Like [`Self::stage_record`], with the battery normaliser enabled on T.
    /// Only the first accepted writer evaluates the plan, under the same
    /// device lock as status and anchor writes. No external effects are
    /// permitted inside the callback. Cancellation drops the outer transaction.
    /// # Errors
    /// Denies incomplete revisions, unsupported input and inconsistent winners.
    pub async fn stage_with_normaliser(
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
        plan: Option<
            CanroverPlan<
                '_,
                impl FnOnce(CanroverContext) -> Result<CanroverTurn, MqttAuthorizationError>,
            >,
        >,
    ) -> Result<(PostgresCanroverCommit, BootOutcome), MqttAuthorizationError> {
        let mapping = candidate.mapping();
        check_topic(candidate.topic(), ring)?;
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
                kind @ (RecordDisposition::Batch
                | RecordDisposition::Accepted
                | RecordDisposition::AcceptedAlarm
                | RecordDisposition::Reset(_)
                | RecordDisposition::Dropped { .. }) => {
                    if !self.reserve(&mut tx, mapping).await? {
                        return Err(Denied);
                    }
                    let normalise = ring == Ring::Telemetry && plan.is_some();
                    self.insert(&mut tx, candidate, ring, kind, normalise)
                        .await?;
                    if normalise {
                        plan.ok_or(Denied)?
                            .apply(&mut tx, mapping, self, kind)
                            .await?;
                    }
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
        let first = winner.verify(self, candidate, inserted, verify)?;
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
        sqlx::query_file_as!(
            Winner,
            "src/ingestion/canrover_winner.sql",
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
        .fetch_one(db)
        .await
        .map_err(|error| Winner::lookup_error(&error))
    }

    // All unique arbiters resolve to the same tenant and original record.
    // Wait here, then read the complete winner in a fresh statement.
    async fn claim(
        &self,
        db: &mut PgConnection,
        tenant: &str,
        outcome: BootOutcome,
    ) -> Result<bool, MqttAuthorizationError> {
        let outcome = outcome.persisted_name();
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
        candidate: &Candidate,
        ring: Ring,
        kind: RecordDisposition,
        normalise: bool,
    ) -> Result<(), MqttAuthorizationError> {
        let mapping = candidate.mapping();
        let topic = candidate.topic();
        let route = &mapping.route.route;
        let queue = kind.queue();
        let time = self.time.ok_or(Denied)?;
        let execution = replay_fingerprint();
        let written = sqlx::query_file!(
            "src/ingestion/insert_canrover_event.sql",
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
            time.published_ms,
            kind == RecordDisposition::Batch,
            i16::from(candidate.qos()),
            normalise.then_some(self.id.as_str())
        )
        .fetch_optional(db)
        .await
        .map_err(|_| Unavailable)?;
        if written.is_none() {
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
    batch: Option<bool>,
    qos: i16,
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
    fn verify(
        &self,
        record: &BootPublication<'_>,
        candidate: &Candidate,
        inserted: bool,
        verify: impl FnOnce(
            &str,
            &[u8],
            Option<bool>,
            &[u8],
            Option<CanroverTime<'_>>,
        ) -> Option<RecordDisposition>,
    ) -> Result<RecordDisposition, MqttAuthorizationError> {
        let time = self.time()?;
        let first =
            verify(&self.topic, &self.payload, self.history, &self.stable, time).ok_or(Denied)?;
        if self.batch != self.history.map(|_| first == RecordDisposition::Batch)
            || first.reason() != self.reason
            || first.accepted() != self.history.is_some()
            // The outer recovery topic cannot establish the original kind.
            // Recheck the committed projection even for a conflicting retry.
            || self.device_alarm != self.history.map(|_| first == RecordDisposition::AcceptedAlarm)
            || self.queue() != first.queue()
            || (inserted
                && (time != record.time
                    || self.qos != i16::from(candidate.qos())
                    || self.topic != candidate.topic()
                    || self.received != record.received.get()
                    || self.payload != record.payload
                    || self.history.is_some_and(|h| h != record.history)
                    || self
                        .execution
                        .as_deref()
                        .is_some_and(|hash| hash != replay_fingerprint())))
        {
            return Err(Denied);
        }
        Ok(first)
    }

    // A successful key claim requires complete evidence on the fresh read.
    fn lookup_error(error: &sqlx::Error) -> MqttAuthorizationError {
        match error {
            sqlx::Error::RowNotFound => Denied,
            _ => Unavailable,
        }
    }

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

fn check_topic(topic: &str, ring: Ring) -> Result<(), MqttAuthorizationError> {
    match ring {
        _ if topic.ends_with("/recover") => Ok(()),
        Ring::Event if topic.ends_with("/evt") || topic.ends_with("/alm") => Ok(()),
        Ring::Telemetry
            if topic.ends_with("/diag")
                || topic.ends_with("/tlm/live")
                || topic.ends_with("/tlm/hist") =>
        {
            Ok(())
        }
        _ => Err(Denied),
    }
}

#[cfg(test)]
mod tests {
    use super::BootOutcome;
    use crate::error::PostgresRepositoryError;

    #[test]
    fn canrover_outcome_names_are_exact_and_round_trip() {
        for (outcome, name) in [
            (BootOutcome::Accepted, "accepted"),
            (BootOutcome::Quarantined, "quarantined"),
        ] {
            assert_eq!(outcome.persisted_name(), name);
            assert_eq!(
                BootOutcome::from_persisted(name, "ingestion.canrover_outcomes.outcome").unwrap(),
                outcome,
            );
        }
    }

    #[test]
    fn invalid_canrover_outcome_preserves_the_field_without_echoing_data() {
        for field in [
            "ingestion.canrover_outcomes.outcome",
            "ingestion.canrover_receipt_timings.outcome",
        ] {
            for invalid in ["ACCEPTED", "quarantined ", "future"] {
                let error = BootOutcome::from_persisted(invalid, field).unwrap_err();
                assert!(matches!(
                    error,
                    PostgresRepositoryError::CorruptData { field: actual, ref message }
                        if actual == field && !message.contains(invalid)
                ));
            }
        }
    }
}
