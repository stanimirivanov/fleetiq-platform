//! Two exact head reads per commissioned device. History is immutable.
use super::{PostgresCanroverCommit, PostgresProtocolRoutingRepository, mqtt_evidence};
use fleetiq_domain::UnixTimeMillis;
use fleetiq_ingestion::{
    MqttConnectionEvidence,
    mqtt::{
        MqttAuthorizationError::{self, Denied, Unavailable},
        canrover::{BrokerPolicy, Candidate, Mapping, StateScope},
    },
};
use fleetiq_protocol_sdk::replay_wire::replay_fingerprint;
use sqlx::{PgConnection, PgPool};
use std::{fmt, time::Duration};

/// Exact retained publication for host revalidation only.
pub struct RetainedReport {
    topic: String,
    payload: Vec<u8>,
    received: UnixTimeMillis,
    projection: StateUpdate,
}

impl RetainedReport {
    /// Original authorized topic.
    pub fn topic(&self) -> &str {
        &self.topic
    }
    /// Exact CBOR. May contain private modem identifiers.
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }
    /// First applicable host receipt for these bytes.
    pub const fn received(&self) -> UnixTimeMillis {
        self.received
    }
    /// Typed host evidence, validated on read.
    pub const fn projection(&self) -> &StateUpdate {
        &self.projection
    }
}

impl fmt::Debug for RetainedReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RetainedReport").finish_non_exhaustive()
    }
}

/// Trusted input to the host's private device projection.
#[derive(Debug)]
pub struct CanroverSnapshots {
    /// Latest slot set.
    pub metadata: Option<RetainedReport>,
    /// Latest status or Will.
    pub status: Option<RetainedReport>,
}

/// Host-selected projection of one applicable, validated publication.
#[derive(Debug)]
pub struct StateUpdate {
    /// Effective heartbeat period on status, absent on metadata.
    pub heartbeat: Option<Duration>,
    /// Outstanding operator alert on status, including across Wills.
    pub stuck_since: Option<UnixTimeMillis>,
    /// Progress observed after this connection's initial snapshot.
    pub advanced: bool,
}

/// Complete validated alarm list for a non-Will status. Keep the lists
/// aligned while converting to PostgreSQL arrays for the snapshot insert.
pub struct CanroverAlarmReport<'a> {
    boot: i64,
    next: i64,
    ids: Vec<i64>,
    keys: Vec<&'a str>,
    buses: Vec<Option<i16>>,
}

impl<'a> CanroverAlarmReport<'a> {
    /// Preserve the original boot, exclusive E frontier and activation IDs.
    /// The trusted host supplies the bounded, validated list from the
    /// same publication. PostgreSQL rechecks the persisted invariants.
    #[must_use]
    pub fn new(
        boot: std::num::NonZeroU32,
        next: u32,
        listed: impl Iterator<Item = (u32, &'a str, Option<u8>)>,
    ) -> Self {
        let mut report = Self {
            boot: i64::from(boot.get()),
            next: i64::from(next),
            ids: Vec::new(),
            keys: Vec::new(),
            buses: Vec::new(),
        };
        for (id, key, bus) in listed {
            report.ids.push(i64::from(id));
            report.keys.push(key);
            report.buses.push(bus.map(i16::from));
        }
        report
    }
}

impl fmt::Debug for CanroverAlarmReport<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CanroverAlarmReport")
            .finish_non_exhaustive()
    }
}

impl CanroverSnapshots {
    /// Read the exact current assignment and adapter evidence in one snapshot.
    /// The caller supplies the latest independent broker audit.
    /// # Errors
    /// Denies retired assignments, changed policies, stale routes or failed reads.
    pub async fn read(
        pool: &PgPool,
        scope: &StateScope,
        policy: &BrokerPolicy,
    ) -> Result<(Self, Option<MqttConnectionEvidence>), MqttAuthorizationError> {
        let mapping = scope.authorize(policy)?;
        let mut tx = pool.begin().await.map_err(|_| Unavailable)?;
        sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(|_| Unavailable)?;
        let (channel, claim) = scope.registration();
        let actual = PostgresProtocolRoutingRepository::lookup(&mut *tx, channel, claim)
            .await
            .map_err(|_| Unavailable)?;
        if actual.as_ref() != Some(&mapping.route) {
            return Err(Denied);
        }
        let state = Self::latest(&mut tx, mapping).await?;
        let route = &mapping.route.route;
        let adapter = mqtt_evidence::read(&mut tx, &route.tenant_id, &route.device_asset_id)
            .await
            .map_err(|_| Unavailable)?;
        tx.commit().await.map_err(|_| Unavailable)?;
        scope.authorize(policy)?;
        Ok((state, adapter))
    }

    /// Serialize both topics under the same transaction lock before comparing
    /// their committed heads. Hash collisions only serialize unrelated writers.
    /// A stale or duplicate report confirms the durable winner without writing.
    /// Transfer the transaction to the original candidate's commissioning fence.
    /// # Errors
    /// Denies inconsistent state or a suppressed write. Cancellation rolls back.
    pub async fn stage(
        pool: &PgPool,
        candidate: &Candidate,
        payload: &[u8],
        received: UnixTimeMillis,
        reconcile: impl FnOnce(&Self) -> Result<Option<StateUpdate>, MqttAuthorizationError>,
    ) -> Result<PostgresCanroverCommit, MqttAuthorizationError> {
        Self::stage_with_alarms(pool, candidate, payload, received, None, reconcile).await
    }

    /// Use the same ordering and commit fence as [`Self::stage`]. Only an
    /// applicable status may replace its device alarm list.
    /// # Errors
    /// Denies inconsistent state or a suppressed write. Cancellation rolls back.
    pub async fn stage_with_alarms(
        pool: &PgPool,
        candidate: &Candidate,
        payload: &[u8],
        received: UnixTimeMillis,
        alarms: Option<CanroverAlarmReport<'_>>,
        reconcile: impl FnOnce(&Self) -> Result<Option<StateUpdate>, MqttAuthorizationError>,
    ) -> Result<PostgresCanroverCommit, MqttAuthorizationError> {
        if !candidate.topic().ends_with("/meta") && !candidate.topic().ends_with("/status") {
            return Err(Denied);
        }
        let mapping = candidate.mapping();
        let route = &mapping.route.route;
        let mut tx = pool.begin().await.map_err(|_| Unavailable)?;
        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtext($1), hashtext($2))",
            route.tenant_id.as_str(),
            route.device_asset_id.as_str(),
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| Unavailable)?;
        // READ COMMITTED gives this statement a fresh view after the wait.
        let heads = Self::latest(&mut tx, mapping).await?;
        if let Some(update) = reconcile(&heads)? {
            heads
                .append(
                    &mut tx,
                    candidate,
                    payload,
                    received,
                    update,
                    alarms.as_ref(),
                )
                .await?;
        }
        Ok(PostgresCanroverCommit::new(tx))
    }

    async fn latest(
        db: &mut PgConnection,
        mapping: &Mapping,
    ) -> Result<Self, MqttAuthorizationError> {
        Ok(Self {
            metadata: latest(db, mapping, "meta").await?,
            status: latest(db, mapping, "status").await?,
        })
    }

    fn status_fields(
        &self,
        update: &StateUpdate,
    ) -> Result<(Option<i32>, Option<&'static str>), MqttAuthorizationError> {
        let prior = self.status.as_ref().and_then(|s| s.projection.stuck_since);
        let alert = match (update.heartbeat, prior, update.stuck_since) {
            (Some(_), None, Some(_)) => Some("raised"),
            (Some(_), Some(_), None) => Some("cleared"),
            _ => None,
        };
        let seconds = update
            .heartbeat
            .map(|period| {
                if period.subsec_nanos() != 0 {
                    return Err(Denied);
                }
                i32::try_from(period.as_secs()).map_err(|_| Denied)
            })
            .transpose()?;
        Ok((seconds, alert))
    }

    async fn append(
        &self,
        db: &mut PgConnection,
        candidate: &Candidate,
        payload: &[u8],
        received: UnixTimeMillis,
        update: StateUpdate,
        alarms: Option<&CanroverAlarmReport<'_>>,
    ) -> Result<(), MqttAuthorizationError> {
        let route = &candidate.mapping().route.route;
        let execution = replay_fingerprint();
        let (seconds, alert) = self.status_fields(&update)?;
        let inserted = sqlx::query_scalar!(
            r#"
            WITH report AS (
                INSERT INTO ingestion.canrover_snapshots (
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
                    execution_sha256,
                    advanced,
                    heartbeat_seconds,
                    stuck_since_ms,
                    queue_alert,
                    alarm_boot,
                    event_next,
                    alarm_ids,
                    alarm_keys,
                    alarm_buses)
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
                    $17,
                    $18,
                    $19,
                    $20)
            RETURNING *)
            SELECT EXISTS (
                    SELECT 1
                    FROM report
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
                        AND execution_sha256 = $11
                        AND advanced = $12
                        AND heartbeat_seconds IS NOT DISTINCT FROM $13
                        AND stuck_since_ms IS NOT DISTINCT FROM $14
                        AND queue_alert IS NOT DISTINCT FROM $15
                        AND alarm_boot IS NOT DISTINCT FROM $16
                        AND event_next IS NOT DISTINCT FROM $17
                        AND alarm_ids IS NOT DISTINCT FROM $18
                        AND alarm_keys IS NOT DISTINCT FROM $19
                        AND alarm_buses IS NOT DISTINCT FROM $20) AS "written!"
            "#,
            route.tenant_id.as_str(),
            route.device_asset_id.as_str(),
            route.channel_id.as_str(),
            i64::from(route.revision.get()),
            candidate.mapping().authority.as_str(),
            &candidate.mapping().org,
            &candidate.mapping().device.client_id,
            candidate.topic(),
            received.get(),
            payload,
            execution.as_slice(),
            update.advanced,
            seconds,
            update.stuck_since.map(UnixTimeMillis::get),
            alert,
            alarms.map(|a| a.boot),
            alarms.map(|a| a.next),
            alarms.map(|a| a.ids.as_slice()),
            alarms.map(|a| a.keys.as_slice()) as Option<&[&str]>,
            alarms.map(|a| a.buses.as_slice()) as Option<&[Option<i16>]>
        )
        .fetch_one(db)
        .await
        .map_err(|_| Unavailable)?;
        inserted.then_some(()).ok_or(Denied)
    }
}

async fn latest(
    db: &mut PgConnection,
    mapping: &Mapping,
    suffix: &str,
) -> Result<Option<RetainedReport>, MqttAuthorizationError> {
    let route = &mapping.route.route;
    let topic = format!(
        "fms/v1/{}/dev/{}/{suffix}",
        mapping.org, mapping.device.client_id
    );
    let row = sqlx::query!(
        r"
        SELECT topic,
            payload,
            received_at_ms,
            advanced,
            heartbeat_seconds,
            stuck_since_ms
        FROM ingestion.canrover_snapshots
        WHERE tenant_id = $1
            AND device_asset_id = $2
            AND channel_id = $3
            AND authority = $4
            AND topic = $5
        ORDER BY evidence_id DESC
        LIMIT 1
        ",
        route.tenant_id.as_str(),
        route.device_asset_id.as_str(),
        route.channel_id.as_str(),
        mapping.authority.as_str(),
        topic
    )
    .fetch_optional(db)
    .await
    .map_err(|_| Unavailable)?;
    let Some(row) = row else {
        return Ok(None);
    };
    if row.topic != topic
        || !(1..=16_384).contains(&row.payload.len())
        || row.received_at_ms < 0
        || row.stuck_since_ms.is_some_and(|t| t < 0)
    {
        return Err(Denied);
    }
    let heartbeat = match (suffix, row.heartbeat_seconds) {
        ("meta", None) if row.stuck_since_ms.is_none() => None,
        ("status", Some(seconds @ 60..=3600)) => {
            Some(Duration::from_secs(u64::from(seconds.cast_unsigned())))
        }
        _ => return Err(Denied),
    };
    Ok(Some(RetainedReport {
        topic: row.topic,
        payload: row.payload,
        received: UnixTimeMillis::new(row.received_at_ms),
        projection: StateUpdate {
            advanced: row.advanced,
            heartbeat,
            stuck_since: row.stuck_since_ms.map(UnixTimeMillis::new),
        },
    }))
}
