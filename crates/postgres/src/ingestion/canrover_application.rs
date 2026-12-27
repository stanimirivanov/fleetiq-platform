//! One `FleetIQ` application inbox. The live subscriber never claims work.
use bigdecimal::BigDecimal;
use fleetiq_domain::TenantId;
use fleetiq_ingestion::mqtt::{
    MqttAuthorizationError::{self, Denied, Unavailable},
    canrover::Ring,
};
use fleetiq_telemetry::AcceptedMessageId;
use sqlx::{PgConnection, PgPool};
use std::fmt;

/// One database-clock lease, bound to its database, tenant and original input.
/// Dropping it leaves the work eligible again after thirty seconds.
pub struct CanroverClaim {
    pool: PgPool,
    tenant: TenantId,
    id: AcceptedMessageId,
    generation: i64,
    input: CanroverInput,
}

/// Immutable application handoff. No device or broker credentials.
pub struct CanroverInput {
    /// Commissioned organization.
    pub org: String,
    /// Registered device.
    pub did: String,
    /// Original ring.
    pub ring: Ring,
    /// Creating boot.
    pub boot: u32,
    /// Sequence on that ring.
    pub sequence: u32,
    /// Complete original stable bytes after isolated validation.
    pub stable: Vec<u8>,
}

/// Application projection to save under the exact input's lease.
pub struct CanroverResult<'a> {
    /// Original device clock.
    pub clock: &'a str,
    /// UTC Unix milliseconds or milliseconds since boot.
    pub source_ms: i64,
    /// Age of that clock in seconds when synchronized.
    pub age: Option<u32>,
    /// Business result.
    pub effect: CanroverEffect<'a>,
}

/// Only the event, device alarm or diagnostic belonging to this work can complete it.
pub enum CanroverEffect<'a> {
    /// A generic device event, including future keys.
    Event {
        /// Full event key.
        key: &'a str,
        /// Reporting slot.
        slot: &'a str,
        /// FMS severity code.
        severity: u8,
    },
    /// Device alarm transition on E. The creating boot and device scope
    /// the activation sequence. A later sequence for that ID is a clear.
    DeviceAlarm {
        /// Original device alarm key, including minor additions.
        key: &'a str,
        /// Activation sequence in the original boot.
        id: u32,
        /// CAN bus number when applicable.
        bus: Option<u8>,
        /// Registry severity.
        severity: u8,
    },
    /// Cumulative diagnostic counters with missing values left absent.
    Diagnostic {
        /// Uptime in seconds.
        uptime: u32,
        /// Actual drops.
        dropped: Option<u64>,
        /// Received but quarantined records.
        quarantined: Option<u64>,
    },
}

macro_rules! redacted {
    ($($name:ty),+) => {$(
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name)).finish_non_exhaustive()
            }
        }
    )+};
}
redacted!(
    CanroverClaim,
    CanroverInput,
    CanroverResult<'_>,
    CanroverEffect<'_>
);

// Lock tenant before progress in both transactions. Suspension orders
// against each commit without coupling consumption to a live assignment.
async fn active(db: &mut PgConnection, tenant: &TenantId) -> Result<(), MqttAuthorizationError> {
    let enabled = sqlx::query_scalar!(
        "SELECT is_active FROM metadata.tenants WHERE tenant_id = $1 FOR SHARE",
        tenant.as_str()
    )
    .fetch_optional(db)
    .await
    .map_err(|_| Unavailable)?;
    (enabled == Some(true)).then_some(()).ok_or(Denied)
}

impl CanroverClaim {
    /// Lease one eligible item for the host-selected tenant. Locked and
    /// completed items are skipped. A retry never advances a global cursor.
    /// # Errors
    /// Denies inactive tenants or inconsistent input. Storage failures
    /// (including an uncertain claim commit) are retryable after expiry.
    pub async fn next(
        pool: &PgPool,
        tenant: &TenantId,
    ) -> Result<Option<Self>, MqttAuthorizationError> {
        let mut tx = pool.begin().await.map_err(|_| Unavailable)?;
        active(&mut tx, tenant).await?;
        let row = sqlx::query!(
            r#"
            WITH ready AS (
                SELECT tenant_id,
                    message_id
                FROM ingestion.canrover_application_progress
                WHERE tenant_id = $1
                    AND available_at <= (
                        SELECT ingestion.canrover_lease_time ())
                    ORDER BY available_at,
                        message_id
                    FOR UPDATE
                        SKIP LOCKED
                    LIMIT 1)
            UPDATE
                ingestion.canrover_application_progress p
            SET generation = p.generation + 1,
                available_at = ingestion.canrover_lease_time () + INTERVAL '30 seconds'
            FROM ready
                JOIN ingestion.canrover_application_inputs i USING (tenant_id, message_id)
            WHERE p.tenant_id = $1
                AND i.tenant_id = p.tenant_id
                AND p.message_id = i.message_id
            RETURNING p.message_id,
                p.generation,
                i.org AS "org!",
                i.did AS "did!",
                i.ring AS "ring!",
                i.boot AS "boot!",
                i.ring_sequence AS "sequence!",
                i.stable_bytes AS "stable!"
            "#,
            tenant.as_str()
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Unavailable)?;
        let Some(row) = row else {
            tx.commit().await.map_err(|_| Unavailable)?;
            return Ok(None);
        };
        let claim = Self {
            pool: pool.clone(),
            tenant: tenant.clone(),
            id: AcceptedMessageId::new(row.message_id).map_err(|_| Denied)?,
            generation: row.generation,
            input: CanroverInput {
                org: row.org,
                did: row.did,
                ring: match row.ring.as_str() {
                    "e" => Ring::Event,
                    "t" => Ring::Telemetry,
                    _ => return Err(Denied),
                },
                boot: u32::try_from(row.boot).map_err(|_| Denied)?,
                sequence: u32::try_from(row.sequence).map_err(|_| Denied)?,
                stable: row.stable,
            },
        };
        tx.commit().await.map_err(|_| Unavailable)?;
        Ok(Some(claim))
    }

    /// Run the trusted host's stateless decoder on this claim's own input.
    /// A function pointer cannot capture a result from another delivery.
    /// Lock the exact generation before applying its local business effect.
    /// Recheck expiry after the insert. Both writes roll back on any failure.
    /// # Errors
    /// Denies stale ownership, inactive tenants and mismatched projections.
    /// On uncertain commit resume with [`Self::next`]. A committed result
    /// can never be selected again.
    pub async fn complete(
        &self,
        project: fn(&CanroverInput) -> Result<CanroverResult<'_>, MqttAuthorizationError>,
    ) -> Result<(), MqttAuthorizationError> {
        let result = project(&self.input)?;
        let mut tx = self.pool.begin().await.map_err(|_| Unavailable)?;
        active(&mut tx, &self.tenant).await?;
        let owned = sqlx::query_scalar!(
            r"
            SELECT generation
            FROM ingestion.canrover_application_progress
            WHERE tenant_id = $1
                AND message_id = $2
                AND generation = $3
                AND available_at > ingestion.canrover_lease_time ()
            FOR UPDATE
            ",
            self.tenant.as_str(),
            self.id.as_str(),
            self.generation
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Unavailable)?;
        if owned.is_none() {
            return Err(Denied);
        }
        self.apply(&mut tx, result).await?;
        let advanced = sqlx::query!(
            r"
            UPDATE
                ingestion.canrover_application_progress
            SET available_at = NULL
            WHERE tenant_id = $1
                AND message_id = $2
                AND generation = $3
                AND available_at > ingestion.canrover_lease_time ()
            ",
            self.tenant.as_str(),
            self.id.as_str(),
            self.generation
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| Unavailable)?;
        if advanced.rows_affected() != 1 {
            return Err(Denied);
        }
        tx.commit().await.map_err(|_| Unavailable)
    }

    async fn apply(
        &self,
        db: &mut PgConnection,
        result: CanroverResult<'_>,
    ) -> Result<(), MqttAuthorizationError> {
        let row = ResultColumns::project(&self.input, result.effect)?;
        let saved = sqlx::query!(
            r"
            INSERT INTO ingestion.canrover_application_results (
                tenant_id,
                message_id,
                generation,
                clock_source,
                source_ms,
                clock_age_seconds,
                event_key,
                source_slot,
                severity,
                uptime_seconds,
                dropped,
                quarantined,
                alarm_key,
                alarm_id,
                alarm_bus)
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
                $15)
            ",
            self.tenant.as_str(),
            self.id.as_str(),
            self.generation,
            result.clock,
            result.source_ms,
            result.age.map(i64::from),
            row.event_key,
            row.slot,
            row.severity,
            row.uptime,
            row.dropped,
            row.quarantined,
            row.alarm_key,
            row.alarm_id,
            row.alarm_bus
        )
        .execute(db)
        .await
        .map_err(|_| Unavailable)?;
        (saved.rows_affected() == 1).then_some(()).ok_or(Denied)
    }
}

// Only the selected projection populates its columns. In particular,
// absent counters and an absent alarm ID must remain NULL.
#[derive(Default)]
struct ResultColumns<'a> {
    event_key: Option<&'a str>,
    slot: Option<&'a str>,
    severity: Option<i16>,
    uptime: Option<i64>,
    dropped: Option<BigDecimal>,
    quarantined: Option<BigDecimal>,
    alarm_key: Option<&'a str>,
    alarm_id: Option<i64>,
    alarm_bus: Option<i16>,
}

impl<'a> ResultColumns<'a> {
    fn project(
        input: &CanroverInput,
        effect: CanroverEffect<'a>,
    ) -> Result<Self, MqttAuthorizationError> {
        match (input.ring, effect) {
            (
                Ring::Event,
                CanroverEffect::Event {
                    key,
                    slot,
                    severity,
                },
            ) => Ok(Self {
                event_key: Some(key),
                slot: Some(slot),
                severity: Some(i16::from(severity)),
                ..Self::default()
            }),
            (
                Ring::Event,
                CanroverEffect::DeviceAlarm {
                    key,
                    id,
                    bus,
                    severity,
                },
            ) if id <= input.sequence => Ok(Self {
                alarm_key: Some(key),
                alarm_id: Some(i64::from(id)),
                alarm_bus: bus.map(i16::from),
                slot: Some("dev"),
                severity: Some(i16::from(severity)),
                ..Self::default()
            }),
            (
                Ring::Telemetry,
                CanroverEffect::Diagnostic {
                    uptime,
                    dropped,
                    quarantined,
                },
            ) => Ok(Self {
                uptime: Some(i64::from(uptime)),
                dropped: dropped.map(BigDecimal::from),
                quarantined: quarantined.map(BigDecimal::from),
                ..Self::default()
            }),
            _ => Err(Denied),
        }
    }
}
