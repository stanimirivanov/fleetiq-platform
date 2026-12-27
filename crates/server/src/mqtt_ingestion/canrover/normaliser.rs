//! Rebuild a private equipment timeline from immutable first decisions.
//! Only the new T winner contributes work. No connection or permits here.
mod messages;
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

pub(super) enum Accepted<'a> {
    Batch(BatteryEvidence<'a>),
    Application(BootEvent<'a>),
}

// The first resolution is evidence. Never ask a later clock snapshot
// or a newer template to reinterpret a committed equipment transition.
#[derive(Serialize, Deserialize)]
struct Resolution {
    t0: u64,
    anchor: Option<u32>,
    bounds: Option<(u64, u64)>,
}

impl Resolution {
    fn new(time: &BatchTime) -> Result<Self, MqttAuthorizationError> {
        let unsigned = |n| u64::try_from(n).map_err(|_| Denied);
        Ok(Self {
            t0: unsigned(time.t0)?,
            anchor: time
                .anchor
                .map(u32::try_from)
                .transpose()
                .map_err(|_| Denied)?,
            bounds: match time.bounds {
                Some((lo, hi)) => Some((unsigned(lo)?, unsigned(hi)?)),
                None => None,
            },
        })
    }

    fn clock(&self) -> Result<Clock, MqttAuthorizationError> {
        match (self.anchor, self.bounds) {
            (None, None) => Ok(Clock::Device),
            (Some(anchor_sequence), None) => Ok(Clock::Anchored {
                t0_ms: self.t0,
                anchor_sequence,
            }),
            (None, Some((lo_ms, hi_ms))) => Ok(Clock::Estimated { lo_ms, hi_ms }),
            _ => Err(Denied),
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
    worker: LiveResponse,
    resolution: Option<Resolution>,
    template: Option<Matched>,
}

fn restore(equipment: &mut Equipment<'_>, prior: &PriorTurn) -> Result<(), MqttAuthorizationError> {
    let saved: Replay = serde_json::from_str(&prior.context).map_err(|_| Denied)?;
    if saved.version != 1 {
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
    let clock = saved
        .resolution
        .as_ref()
        .map(Resolution::clock)
        .transpose()?;
    equipment
        .restore(
            &prior.topic,
            &prior.publication,
            u8::try_from(prior.qos).map_err(|_| Denied)?,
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
            last_event = last_event.max(prior.last_event);
            restore(&mut equipment, prior)?;
        }
        let resolution = context.time.as_ref().map(Resolution::new).transpose()?;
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
                    .apply(batch, time.clock()?, schedule.as_ref())
                    .map_err(|_| Denied)?;
                (Some(messages::revision(batch, time, &changes)?), changes)
            }
            Self::Application(event) => (
                None,
                equipment.include_diagnostic(event).map_err(|_| Denied)?,
            ),
        };
        let messages = messages::ordered(revision.as_ref(), changes, received, last_event)?;
        Ok(CanroverTurn {
            context: json!({
                "version": 1, "worker": worker, "resolution": resolution, "template": matched
            }),
            equipment: messages::open(&equipment),
            revision,
            messages,
        })
    }
}
