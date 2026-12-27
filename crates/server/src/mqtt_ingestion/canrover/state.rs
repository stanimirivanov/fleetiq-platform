//! Retained reports do not enter the event ledger or grant a receipt.
use super::{
    BootTurn, BrokerPolicy, Committed, Connection, Delivery, Failure, PgPool, Rejected,
    authorization, delivery::damage, profile, received,
};
use fleetiq_canrover::{BootProfile, IdList, Mode, Report, Snapshot, Status};
use fleetiq_domain::UnixTimeMillis;
use fleetiq_ingestion::{
    MqttConnectionEvidence,
    mqtt::{
        MqttAuthorizationError::{self, Denied},
        canrover::{Candidate, StateScope},
    },
};
use fleetiq_postgres::{CanroverSnapshots, DamagedEvent, RetainedReport, StateUpdate};
use std::{num::NonZeroU32, time::Duration};

/// Independent of the adapter, measurements and any health assessment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceEvidence {
    /// No applicable report or an uncertain host clock.
    Unknown,
    /// First retained report on this subscription, possibly historical.
    Snapshot,
    /// Subsequent progress. Even this may have been queued by the broker.
    Reported(Mode),
    /// No applicable progress for two heartbeat periods.
    Stale,
}

/// Metadata applicable to the latest known boot.
#[derive(Debug)]
pub struct CanroverMetadata {
    /// Original boot.
    pub boot: NonZeroU32,
    /// Host receipt of this configuration.
    pub received: UnixTimeMillis,
    /// Progress observed after this connection’s initial metadata.
    pub advanced: bool,
    /// Optional device clock for ordering same-boot configurations.
    pub published_at_ms: Option<u64>,
    /// Complete replacement set, never merged with superseded slots.
    pub lists: Vec<IdList>,
}

/// Bounded internal normaliser evidence. No socket or worker health inference.
#[derive(Debug)]
pub struct CanroverDeviceState {
    /// Latest applicable device evidence as of the supplied clock.
    pub device: DeviceEvidence,
    /// Last report, even when stale.
    pub status: Option<Status>,
    /// Original host receipt of the latest applicable status.
    pub received: Option<UnixTimeMillis>,
    /// Outstanding operator alert, retained through Wills and expiry.
    pub queue_stuck_since: Option<UnixTimeMillis>,
    /// Current slot evidence when known.
    pub metadata: Option<CanroverMetadata>,
    /// Last adapter observation, with its independent expiry.
    pub adapter: Option<MqttConnectionEvidence>,
    /// No measurement time is supplied by these channels.
    pub telemetry_age: Option<Duration>,
}

/// Private read-only projection of one commissioned device.
#[derive(Debug)]
pub struct CanroverStateReader {
    pool: PgPool,
    scope: StateScope,
}

impl CanroverStateReader {
    pub(super) fn new(pool: PgPool, scope: StateScope) -> Self {
        Self { pool, scope }
    }

    /// Recheck current policy, assignment and admission on every read.
    /// Use the host clock in Unix milliseconds, never the device clock.
    /// # Errors
    /// Denies changed rights, stale authority or inconsistent evidence.
    pub async fn read(
        &self,
        policy: &BrokerPolicy,
        now: UnixTimeMillis,
    ) -> Result<CanroverDeviceState, Failure> {
        let (heads, adapter) = CanroverSnapshots::read(&self.pool, &self.scope, policy)
            .await
            .map_err(authorization)?;
        let mapping = self.scope.authorize(policy).map_err(authorization)?;
        let evidence = Evidence::load(&profile(mapping, 16_384), &heads).map_err(authorization)?;
        let device = evidence.device(now.get());
        Ok(CanroverDeviceState {
            device,
            received: evidence
                .status
                .map(|(s, _)| UnixTimeMillis::new(s.received_at_ms)),
            status: evidence
                .status
                .map(|(_, s)| s)
                .filter(|s| s.report != Report::Will || device != DeviceEvidence::Unknown),
            queue_stuck_since: heads
                .status
                .as_ref()
                .and_then(|row| row.stuck_since_ms)
                .map(UnixTimeMillis::new),
            metadata: evidence.metadata,
            adapter,
            telemetry_age: None,
        })
    }
}

struct Evidence<'a> {
    status: Option<(&'a RetainedReport, Status)>,
    metadata: Option<CanroverMetadata>,
}

impl<'a> Evidence<'a> {
    fn load(
        profile: &BootProfile<'_>,
        heads: &'a CanroverSnapshots,
    ) -> Result<Self, MqttAuthorizationError> {
        let parse = |row: &RetainedReport| {
            profile
                .snapshot(&row.topic, &row.payload)
                .map_err(|_| Denied)
        };
        let status = if let Some(row) = &heads.status {
            let Snapshot::Status(value) = parse(row)? else {
                return Err(Denied);
            };
            Some((row, value))
        } else {
            None
        };
        let metadata = if let Some(row) = &heads.metadata {
            let Snapshot::Metadata {
                boot,
                lists,
                published,
            } = parse(row)?
            else {
                return Err(Denied);
            };
            Some(CanroverMetadata {
                boot,
                lists,
                published_at_ms: published,
                advanced: row.advanced,
                received: UnixTimeMillis::new(row.received_at_ms),
            })
        } else {
            None
        };
        // An earlier boot cannot describe the current hardware or state.
        // Keep any open queue alert independently until explicit resync.
        match (&status, &metadata) {
            (Some((_, s)), Some(m)) if s.boot > m.boot => Ok(Self {
                status,
                metadata: None,
            }),
            (Some((_, s)), Some(m)) if s.boot < m.boot => Ok(Self {
                status: None,
                metadata,
            }),
            _ => Ok(Self { status, metadata }),
        }
    }

    fn newer_metadata(
        &self,
        boot: NonZeroU32,
        published: Option<u64>,
        received: UnixTimeMillis,
        duplicate: bool,
    ) -> bool {
        if self.status.is_some_and(|(_, s)| s.boot > boot) {
            return false;
        }
        let Some(old) = &self.metadata else {
            return true;
        };
        if boot != old.boot {
            return boot > old.boot;
        }
        // Metadata has neither connection nor uptime. With no comparable
        // device clocks, keep broker order and never promote an ambiguous retry.
        match (published, old.published_at_ms) {
            (Some(new), Some(prior)) => new > prior,
            _ => !duplicate && received >= old.received,
        }
    }

    fn apply_status(
        &self,
        status: Status,
        received: UnixTimeMillis,
        advanced: bool,
        outstanding: Option<i64>,
    ) -> Result<Option<StateUpdate>, MqttAuthorizationError> {
        if self.metadata.as_ref().is_some_and(|m| m.boot > status.boot)
            || self.status.is_some_and(|(_, old)| !status.supersedes(old))
        {
            return Ok(None);
        }
        let previous_heartbeat = self
            .status
            .filter(|(_, old)| old.boot == status.boot)
            .and_then(|(row, _)| row.heartbeat_seconds);
        let heartbeat = status
            .heartbeat
            .map(i32::try_from)
            .transpose()
            .map_err(|_| Denied)?
            .or(previous_heartbeat)
            .unwrap_or(900);
        let stuck_since_ms = if status.report == Report::Will {
            outstanding
        } else if status.stuck {
            Some(outstanding.unwrap_or(received.get()))
        } else {
            None
        };
        Ok(Some(StateUpdate {
            heartbeat_seconds: Some(heartbeat),
            stuck_since_ms,
            advanced,
        }))
    }

    fn device(&self, now: i64) -> DeviceEvidence {
        let Some((row, status)) = self.status else {
            return DeviceEvidence::Unknown;
        };
        if now < row.received_at_ms {
            return DeviceEvidence::Unknown;
        }
        let age = now - row.received_at_ms;
        if status.report == Report::Will && age < 10_000 {
            return DeviceEvidence::Unknown;
        }
        // An applicable metadata change is also contact under FMS 4.5.4.
        // Never restart a Will timer, promote a snapshot or revive a
        // disconnected device on the strength of configuration alone.
        let contact = self
            .metadata
            .as_ref()
            .filter(|m| m.advanced && row.advanced && status.mode != Mode::Offline)
            .map_or(row.received_at_ms, |m| {
                m.received.get().max(row.received_at_ms)
            });
        if now < contact {
            return DeviceEvidence::Unknown;
        }
        if now - contact >= 2000 * i64::from(row.heartbeat_seconds.unwrap_or(900)) {
            return DeviceEvidence::Stale;
        }
        if row.advanced || status.mode == Mode::Offline {
            DeviceEvidence::Reported(status.mode)
        } else {
            DeviceEvidence::Snapshot
        }
    }
}

// Retain As Published preserves the writer's flag on live forwarding too.
// Track progress separately for each topic, resetting on every reconnect.
#[derive(Default)]
pub(super) struct Seen {
    metadata: bool,
    status: bool,
}

impl<E: BootTurn, S> Connection<'_, E, S> {
    pub(super) async fn commit_snapshot(
        &mut self,
        candidate: Candidate,
        input: Delivery<'_>,
    ) -> Result<(Committed, Option<Vec<u8>>), Failure> {
        let received = received(&input)?;
        let profile = profile(self.mapping, self.max_payload);
        let turn = self
            .checked_turn(&profile, input.topic, input.payload)
            .await?;
        let processed = turn.is_some();
        if let Some((request, response)) = turn {
            profile
                .verify_turn(input.topic, &request, response)
                .map_err(|_| Rejected)?;
        }
        let snapshot = match profile.snapshot(input.topic, input.payload) {
            Ok(snapshot) if processed => snapshot,
            Ok(_) => return Err(Rejected),
            Err(reason) => {
                let tx = DamagedEvent {
                    received,
                    payload: input.payload,
                    boot: None,
                    sequence: None,
                    stable: None,
                }
                .stage_damage(&self.pool, &candidate, damage(reason), None)
                .await
                .map_err(authorization)?;
                let proof = self
                    .host
                    .commit(candidate, None, tx)
                    .await
                    .map_err(authorization)?;
                return Ok((proof, None));
            }
        };
        let seen = match snapshot {
            Snapshot::Metadata { .. } => &mut self.seen.metadata,
            Snapshot::Status(_) => &mut self.seen.status,
        };
        let tx =
            CanroverSnapshots::stage(&self.pool, &candidate, input.payload, received, |heads| {
                let prior = Evidence::load(&profile, heads)?;
                let advanced = *seen && !input.duplicate;
                match snapshot {
                    Snapshot::Status(status) => prior.apply_status(
                        status,
                        received,
                        advanced,
                        heads.status.as_ref().and_then(|row| row.stuck_since_ms),
                    ),
                    Snapshot::Metadata {
                        boot, published, ..
                    } if heads
                        .metadata
                        .as_ref()
                        .is_some_and(|row| row.payload == input.payload)
                        || !prior.newer_metadata(boot, published, received, input.duplicate) =>
                    {
                        Ok(None)
                    }
                    Snapshot::Metadata { .. } => Ok(Some(StateUpdate {
                        heartbeat_seconds: None,
                        stuck_since_ms: None,
                        advanced,
                    })),
                }
            })
            .await
            .map_err(authorization)?;
        let proof = self
            .host
            .commit(candidate, Some(profile.did), tx)
            .await
            .map_err(authorization)?;
        *seen = true;
        Ok((proof, None))
    }
}
