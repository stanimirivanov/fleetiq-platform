//! Rebuild a private equipment timeline from immutable first decisions.
//! Only the new T winner contributes work. No connection or permits here.
mod correction;
pub use correction::CanroverCorrection;
#[cfg(test)]
pub(super) use correction::HistoricalTurn;
pub(super) use correction::{correct, refresh_times};
mod messages;
mod wire;
use fleetiq_canrover::{
    BatteryEvidence, BootEvent, BootProfile,
    battery::equipment::{Cadence, Clock, Equipment, Schedule, Template},
};
use fleetiq_domain::UnixTimeMillis;
use fleetiq_ingestion::mqtt::MqttAuthorizationError::{self, Denied};
use fleetiq_postgres::{BatchTime, CanroverContext, CanroverTurn, PriorTurn};
use fleetiq_protocol_sdk::live_wire::LiveResponse;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub(super) use wire::encode;

pub(super) enum Accepted<'a> {
    Batch(BatteryEvidence<'a>),
    Application(BootEvent<'a>),
}

// The first resolution is evidence. Never ask a later clock snapshot
// or a newer template to reinterpret a committed equipment transition.
#[derive(Serialize, Deserialize)]
struct Resolution {
    t0: u64,
    basis: Basis,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
enum Basis {
    Device,
    Anchored { witness: u32 },
    Estimated { lo: u64, hi: u64 },
}

impl From<BatchTime> for Resolution {
    fn from(time: BatchTime) -> Self {
        match time {
            BatchTime::Device(t0) => Self {
                t0,
                basis: Basis::Device,
            },
            BatchTime::Anchored { t0, witness } => Self {
                t0,
                basis: Basis::Anchored { witness },
            },
            BatchTime::Estimated { t0, lo, hi } => Self {
                t0,
                basis: Basis::Estimated { lo, hi },
            },
        }
    }
}

impl Resolution {
    fn clock(&self) -> Clock {
        match self.basis {
            Basis::Device => Clock::Device,
            Basis::Anchored { witness } => Clock::Anchored {
                t0_ms: self.t0,
                anchor_sequence: witness,
            },
            Basis::Estimated { lo, hi } => Clock::Estimated {
                lo_ms: lo,
                hi_ms: hi,
            },
        }
    }
}

#[derive(Serialize, Deserialize)]
enum Period {
    Periodic(u32),
    OnChange(u32),
}

#[derive(Serialize, Deserialize)]
struct Matched {
    name: String,
    version: u32,
    crc: u32,
    entries: Vec<(u32, Period)>,
}

impl From<Template<'_>> for Matched {
    fn from(template: Template<'_>) -> Self {
        Self {
            name: template.name.to_owned(),
            version: template.version,
            crc: template.crc,
            entries: template
                .entries
                .iter()
                .map(|&(id, timing)| {
                    (
                        id,
                        match timing {
                            Cadence::Periodic { period_ms } => Period::Periodic(period_ms),
                            Cadence::OnChange { keep_alive_ms } => Period::OnChange(keep_alive_ms),
                        },
                    )
                })
                .collect(),
        }
    }
}

#[derive(Deserialize)]
struct Replay {
    version: u32,
    artifact: [u8; 32],
    worker: LiveResponse,
    resolution: Option<Resolution>,
    template: Option<Matched>,
}

fn restore(
    equipment: &mut Equipment<'_>,
    prior: &PriorTurn,
    profile: &BootProfile<'_>,
) -> Result<(), MqttAuthorizationError> {
    let saved: Replay = serde_json::from_str(prior.context()).map_err(|_| Denied)?;
    if saved.version != 1 || saved.artifact != profile.artifact_sha256 {
        return Err(Denied);
    }
    let entries: Vec<_> = saved
        .template
        .iter()
        .flat_map(|t| &t.entries)
        .map(|(id, cadence)| {
            (
                *id,
                match *cadence {
                    Period::Periodic(period_ms) => Cadence::Periodic { period_ms },
                    Period::OnChange(keep_alive_ms) => Cadence::OnChange { keep_alive_ms },
                },
            )
        })
        .collect();
    let template = saved.template.as_ref().map(|t| Template {
        name: &t.name,
        version: t.version,
        crc: t.crc,
        entries: &entries,
    });
    let clock = saved.resolution.as_ref().map(Resolution::clock);
    equipment
        .restore(
            prior.topic(),
            prior.publication(),
            prior.qos(),
            saved.worker,
            clock,
            template,
        )
        .map_err(|_| Denied)
}

impl Accepted<'_> {
    pub(super) fn receipt(&self) -> Vec<u8> {
        match self {
            Self::Batch(batch) => batch.accepted_receipt(),
            Self::Application(event) => event.accepted_receipt(),
        }
    }

    pub(super) fn evaluate(
        &self,
        profile: &BootProfile<'_>,
        context: &CanroverContext,
        worker: &Value,
        received: UnixTimeMillis,
        template: Option<Template<'_>>,
    ) -> Result<CanroverTurn, MqttAuthorizationError> {
        let mut equipment = Equipment::new(profile);
        let mut last_event = None;
        for prior in &context.prior {
            last_event = last_event.max(prior.last_event());
            restore(&mut equipment, prior, profile)?;
        }
        let resolution = context.time.map(Resolution::from);
        let mut matched = None;
        let (revision, changes) = match self {
            Self::Batch(batch) => {
                let time = resolution.as_ref().ok_or(Denied)?;
                let heads = super::state::Evidence::load(profile, &context.snapshots)?;
                let schedule = heads
                    .metadata
                    .filter(|m| m.boot == batch.identity().boot())
                    .and_then(|m| {
                        m.lists
                            .iter()
                            .find_map(|list| Schedule::matching(m.boot, list, template?))
                    });
                if schedule.is_some() {
                    matched = template.map(Matched::from);
                }
                let changes = equipment
                    .apply(batch, time.clock(), schedule.as_ref())
                    .map_err(|_| Denied)?;
                let revision = messages::revision(batch, time, &changes)?;
                wire::check_revision_size(&revision).map_err(|_| Denied)?;
                (Some(revision), changes)
            }
            Self::Application(event) => (
                None,
                equipment.include_diagnostic(event).map_err(|_| Denied)?,
            ),
        };
        let messages = messages::ordered(revision.as_ref(), changes, received, last_event)?;
        CanroverTurn::new(
            json!({
                "version": 1, "artifact": profile.artifact_sha256,
                "worker": worker, "resolution": resolution, "template": matched
            }),
            messages::open(&equipment),
            revision,
            messages,
        )
    }
}
