//! Every rejected delivery has its own immutable bytes and operator handoff.
use super::PostgresCanroverCommit;
use fleetiq_domain::UnixTimeMillis;
use fleetiq_ingestion::mqtt::{
    MqttAuthorizationError::{self, Denied, Unavailable},
    canrover::{Candidate, Ring},
};
use fleetiq_telemetry::AcceptedMessageId;
use sqlx::{PgConnection, PgPool};
use std::{fmt, num::NonZeroU32};

/// Nonterminal damage cannot reserve an original record.
#[derive(Debug, Clone, Copy)]
pub enum Damage {
    /// No deterministic publication.
    Malformed,
    /// Missing or unsupported version.
    Version,
    /// Missing or mismatched identity.
    Identity,
    /// Invalid publication-only metadata.
    Publication,
}

/// Only verified permanent failures may reserve a quarantined outcome.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PermanentFailure {
    /// Invalid stable boot content.
    InvalidBoot,
    /// Invalid stable content outside the boot subset.
    InvalidApplication,
    /// Verified opaque queue header and body.
    Stored,
    /// Verified recovery of permanently unreadable stable bytes.
    Unreadable,
}

impl PermanentFailure {
    pub(super) const fn reason(self) -> &'static str {
        match self {
            Self::InvalidBoot => "invalid_boot",
            Self::InvalidApplication => "invalid_application",
            Self::Stored => "stored",
            Self::Unreadable => "unreadable",
        }
    }
}

pub(super) enum Reason<'a> {
    Damage(Damage),
    First(&'a AcceptedMessageId, PermanentFailure),
    Repeat(&'a AcceptedMessageId),
    Conflict(&'a AcceptedMessageId),
}

impl<'a> Reason<'a> {
    fn columns(self) -> (&'static str, Option<&'a str>) {
        match self {
            Self::Damage(Damage::Malformed) => ("malformed", None),
            Self::Damage(Damage::Version) => ("version", None),
            Self::Damage(Damage::Identity) => ("identity", None),
            Self::Damage(Damage::Publication) => ("publication", None),
            Self::First(id, failure) => (failure.reason(), Some(id.as_str())),
            Self::Repeat(id) => ("repeat", Some(id.as_str())),
            Self::Conflict(id) => ("conflict", Some(id.as_str())),
        }
    }
}

/// Exact delivery with any independently readable fields. No key authority.
pub struct DamagedEvent<'a> {
    /// Host arrival time.
    pub received: UnixTimeMillis,
    /// Original bounded input.
    pub payload: &'a [u8],
    /// Creating boot if readable.
    pub boot: Option<NonZeroU32>,
    /// Original sequence if readable.
    pub sequence: Option<u32>,
    /// Exact digest input if available, including opaque recovery content.
    pub stable: Option<&'a [u8]>,
}

impl fmt::Debug for DamagedEvent<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DamagedEvent").finish_non_exhaustive()
    }
}

impl DamagedEvent<'_> {
    /// Stage unconfirmed damage for broker-only settlement under the same
    /// commissioning guard. Never infer ownership from readable fields.
    /// # Errors
    /// Denies incomplete writes. Retry storage failures with fresh authority.
    pub async fn stage(
        &self,
        pool: &PgPool,
        candidate: &Candidate,
        damage: Damage,
    ) -> Result<PostgresCanroverCommit, MqttAuthorizationError> {
        self.stage_damage(pool, candidate, damage, Some(Ring::Event))
            .await
    }

    /// Preserve the readable ring, if any, without reserving an original key.
    /// # Errors
    /// Denies incomplete writes. Retry storage failures with fresh authority.
    pub async fn stage_damage(
        &self,
        pool: &PgPool,
        candidate: &Candidate,
        damage: Damage,
        ring: Option<Ring>,
    ) -> Result<PostgresCanroverCommit, MqttAuthorizationError> {
        let mut tx = pool.begin().await.map_err(|_| Unavailable)?;
        self.insert(&mut tx, candidate, Reason::Damage(damage), ring)
            .await?;
        Ok(PostgresCanroverCommit::new(tx))
    }

    pub(super) async fn insert(
        &self,
        db: &mut PgConnection,
        candidate: &Candidate,
        cause: Reason<'_>,
        ring: Option<Ring>,
    ) -> Result<(), MqttAuthorizationError> {
        let (reason, message_id) = cause.columns();
        let mapping = candidate.mapping();
        let route = &mapping.route.route;
        // A suppressed or rewritten insertion cannot earn even broker
        // settlement. Check the actual row before queuing the alert.
        let written = sqlx::query!(
            r"
            WITH evidence AS (
                INSERT INTO ingestion.canrover_quarantine (
                    tenant_id,
                    device_asset_id,
                    channel_id,
                    route_revision,
                    authority,
                    org,
                    did,
                    topic,
                    received_at_ms,
                    payload,
                    reason,
                    boot,
                    ring_sequence,
                    stable_bytes,
                    message_id,
                    ring,
                    qos)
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
                    $12,
                    $13,
                    $14,
                    $15,
                    $16,
                    $17)
            RETURNING *)
            INSERT INTO ingestion.canrover_operator_alerts (
                tenant_id,
                delivery_id,
                status)
            SELECT tenant_id,
                delivery_id,
                'pending'
            FROM evidence
            WHERE tenant_id = $1
                AND device_asset_id = $2
                AND channel_id = $3
                AND route_revision = $4
                AND authority = $5
                AND org = $6
                AND did = $7
                AND topic = $8
                AND received_at_ms = $9
                AND payload = $10
                AND reason = $11
                AND boot IS NOT DISTINCT FROM $12
                AND ring_sequence IS NOT DISTINCT FROM $13
                AND stable_bytes IS NOT DISTINCT FROM $14
                AND message_id IS NOT DISTINCT FROM $15
                AND ring IS NOT DISTINCT FROM $16
                AND qos = $17
            ",
            route.tenant_id.as_str(),
            route.device_asset_id.as_str(),
            route.channel_id.as_str(),
            i64::from(route.revision.get()),
            mapping.authority.as_str(),
            &mapping.org,
            &mapping.device.client_id,
            candidate.topic(),
            self.received.get(),
            self.payload,
            reason,
            self.boot.map(|b| i64::from(b.get())),
            self.sequence.map(i64::from),
            self.stable,
            message_id,
            ring.map(Ring::tag),
            i16::from(candidate.qos())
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
