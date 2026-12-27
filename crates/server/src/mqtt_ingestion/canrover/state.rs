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
    /// Optional device publication clock. It may step backwards.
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

impl CanroverDeviceState {
    /// Applicable report for the pinned battery visibility check. Neither
    /// adapter activity nor a retained first snapshot proves recent contact.
    #[must_use]
    pub fn battery_status(&self) -> Option<Status> {
        use fleetiq_canrover::battery::{BUS, SLOT};
        let DeviceEvidence::Reported(mode) = self.device else {
            return None;
        };
        let status = self.status?;
        let metadata = self.metadata.as_ref()?;
        (mode == status.mode()
            && metadata.boot == status.boot()
            && metadata
                .lists
                .iter()
                .any(|list| list.slot == SLOT && list.bus == Some(BUS)))
        .then_some(status)
    }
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
            received: evidence.status.map(|(s, _)| s.received()),
            status: evidence
                .status
                .map(|(_, s)| s)
                .filter(|s| s.report() != Report::Will || device != DeviceEvidence::Unknown),
            queue_stuck_since: heads
                .status
                .as_ref()
                .and_then(|row| row.projection().stuck_since),
            metadata: evidence.metadata,
            adapter,
            telemetry_age: None,
        })
    }
}

pub(super) struct Evidence<'a> {
    status: Option<(&'a RetainedReport, Status)>,
    pub(super) metadata: Option<CanroverMetadata>,
}

impl<'a> Evidence<'a> {
    pub(super) fn load(
        profile: &BootProfile<'_>,
        heads: &'a CanroverSnapshots,
    ) -> Result<Self, MqttAuthorizationError> {
        let parse = |row: &RetainedReport| {
            profile
                .snapshot(row.topic(), row.payload())
                .map_err(|_| Denied)
        };
        let status = if let Some(row) = &heads.status {
            let Snapshot::Status(value) = parse(row)? else {
                return Err(Denied);
            };
            let projection = row.projection();
            if value.heartbeat().is_some_and(|seconds| {
                projection.heartbeat != Some(Duration::from_secs(u64::from(seconds)))
            }) || (value.report() != Report::Will
                && value.stuck() != projection.stuck_since.is_some())
            {
                return Err(Denied);
            }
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
                advanced: row.projection().advanced,
                received: row.received(),
            })
        } else {
            None
        };
        // An earlier boot cannot describe the current hardware or state.
        // Keep any open queue alert independently until explicit resync.
        match (&status, &metadata) {
            (Some((_, s)), Some(m)) if s.boot() > m.boot => Ok(Self {
                status,
                metadata: None,
            }),
            (Some((_, s)), Some(m)) if s.boot() < m.boot => Ok(Self {
                status: None,
                metadata,
            }),
            _ => Ok(Self { status, metadata }),
        }
    }

    // Metadata carries no connection or sequence. Use the ordered, single
    // in-flight delivery stream within one boot, even on a retry after a
    // failed commit. Device UTC can step backwards and DUP is only a hint.
    fn accepts_metadata(&self, boot: NonZeroU32) -> bool {
        self.status.is_none_or(|(_, s)| s.boot() <= boot)
            && self.metadata.as_ref().is_none_or(|m| m.boot <= boot)
    }

    fn apply_status(
        &self,
        status: Status,
        received: UnixTimeMillis,
        advanced: bool,
        outstanding: Option<UnixTimeMillis>,
    ) -> Option<StateUpdate> {
        if self
            .metadata
            .as_ref()
            .is_some_and(|m| m.boot > status.boot())
            || self.status.is_some_and(|(_, old)| !status.supersedes(old))
        {
            return None;
        }
        let previous_heartbeat = self
            .status
            .filter(|(_, old)| old.boot() == status.boot())
            .and_then(|(row, _)| row.projection().heartbeat);
        let heartbeat = status
            .heartbeat()
            .map(|seconds| Duration::from_secs(u64::from(seconds)))
            .or(previous_heartbeat)
            .unwrap_or(Duration::from_mins(15));
        let stuck_since = if status.report() == Report::Will {
            outstanding
        } else if status.stuck() {
            Some(outstanding.unwrap_or(received))
        } else {
            None
        };
        Some(StateUpdate {
            heartbeat: Some(heartbeat),
            stuck_since,
            advanced,
        })
    }

    fn device(&self, now: i64) -> DeviceEvidence {
        let Some((row, status)) = self.status else {
            return DeviceEvidence::Unknown;
        };
        if now < row.received().get() {
            return DeviceEvidence::Unknown;
        }
        let age = now - row.received().get();
        if status.report() == Report::Will && age < 10_000 {
            return DeviceEvidence::Unknown;
        }
        // An applicable metadata change is also contact under FMS 4.5.4.
        // Never restart a Will timer, promote a snapshot or revive a
        // disconnected device on the strength of configuration alone.
        let contact = self
            .metadata
            .as_ref()
            .filter(|m| m.advanced && row.projection().advanced && status.mode() != Mode::Offline)
            .map_or(row.received().get(), |m| {
                m.received.get().max(row.received().get())
            });
        if now < contact {
            return DeviceEvidence::Unknown;
        }
        let Some(heartbeat) = row.projection().heartbeat else {
            return DeviceEvidence::Unknown;
        };
        if Duration::from_millis((now - contact).cast_unsigned()) >= heartbeat * 2 {
            return DeviceEvidence::Stale;
        }
        if row.projection().advanced || status.mode() == Mode::Offline {
            DeviceEvidence::Reported(status.mode())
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
        let (snapshot, alarms) = match profile.snapshot_with_alarms(input.topic, input.payload) {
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
        let report = alarms.map(|a| project_status(self.records, &a));
        let tx = CanroverSnapshots::stage_with_alarms(
            &self.pool,
            &candidate,
            input.payload,
            received,
            report,
            |heads| {
                let prior = Evidence::load(&profile, heads)?;
                let advanced = *seen && !input.duplicate;
                match snapshot {
                    Snapshot::Status(status) => Ok(prior.apply_status(
                        status,
                        received,
                        advanced,
                        heads
                            .status
                            .as_ref()
                            .and_then(|row| row.projection().stuck_since),
                    )),
                    Snapshot::Metadata { boot, .. }
                        if heads
                            .metadata
                            .as_ref()
                            .is_some_and(|row| row.payload() == input.payload)
                            || !prior.accepts_metadata(boot) =>
                    {
                        Ok(None)
                    }
                    Snapshot::Metadata { .. } => Ok(Some(StateUpdate {
                        heartbeat: None,
                        stuck_since: None,
                        advanced,
                    })),
                }
            },
        )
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

fn project_status<'a>(
    records: super::Records<'_>,
    snapshot: &fleetiq_canrover::AlarmSnapshot<'a>,
) -> fleetiq_postgres::CanroverAlarmReport<'a> {
    let report = fleetiq_postgres::CanroverAlarmReport::new(
        snapshot.boot(),
        snapshot.next_sequence(),
        snapshot.entries(),
    );
    let window = |q: fleetiq_canrover::QueueWindow| fleetiq_postgres::CanroverWindow {
        oldest: q.oldest,
        next: q.next,
        drops: q.drops,
    };
    match records {
        super::Records::Boot => report,
        super::Records::Application | super::Records::Telemetry { .. } => {
            report.with_queues(window(snapshot.events()), window(snapshot.telemetry()))
        }
    }
}
