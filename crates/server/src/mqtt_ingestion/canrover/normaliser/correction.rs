use super::super::{
    Failure, IsolatedLive, LiveExecutionFailure, ProtocolPackageRelease, Rejected, Unavailable,
    authorization, profile,
};
use super::{Basis, Denied, MqttAuthorizationError, Resolution, messages, wire};
use fleetiq_canrover::{BootEvidence, EventContent, battery::Catalogue};
use fleetiq_ingestion::mqtt::canrover::AdapterPermit;
use fleetiq_postgres::{BatchTime, CanroverBatch};
use fleetiq_protocol_sdk::live_wire::{LiveRequest, LiveResponse};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::num::NonZeroU32;

/// A single change to the highest interpretation of one retained T batch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CanroverCorrection {
    /// Apply a new anchor or tighter bounds. Keep the latest catalogue.
    Clock,
    /// Select synthetic example-battery v2. Keep the latest acquisition time.
    ExampleBatteryV2,
}

pub(in super::super) trait HistoricalTurn {
    async fn interpret(
        &self,
        release: &ProtocolPackageRelease,
        payload: &[u8],
        catalogue: Catalogue,
    ) -> Result<(LiveRequest, LiveResponse), Failure>;
}

impl HistoricalTurn for IsolatedLive {
    async fn interpret(
        &self,
        release: &ProtocolPackageRelease,
        payload: &[u8],
        catalogue: Catalogue,
    ) -> Result<(LiveRequest, LiveResponse), Failure> {
        self.invoke(release, payload, catalogue.selector(), false)
            .await
            .map_err(|error| match error {
                LiveExecutionFailure::Rejected => Rejected,
                LiveExecutionFailure::Unavailable => Unavailable,
            })
    }
}

impl CanroverCorrection {
    fn select(self, current: &str) -> Result<Catalogue, Failure> {
        match (self, current) {
            (Self::Clock, hash) if hash == Catalogue::Original.hash() => Ok(Catalogue::Original),
            (Self::ExampleBatteryV2, hash) if hash == Catalogue::Original.hash() => {
                Ok(Catalogue::Corrected)
            }
            (_, hash) if hash == Catalogue::Corrected.hash() => Ok(Catalogue::Corrected),
            _ => Err(Rejected),
        }
    }

    fn resolution(
        self,
        previous: Resolution,
        candidate: Option<BatchTime>,
        changed_catalogue: bool,
    ) -> Result<Option<Resolution>, MqttAuthorizationError> {
        if self == Self::ExampleBatteryV2 {
            return Ok(changed_catalogue.then_some(previous));
        }
        let Basis::Estimated { lo, hi } = previous.basis else {
            return Ok(None);
        };
        match candidate.ok_or(Denied)? {
            t @ BatchTime::Anchored { .. } => Ok(Some(t.into())),
            t @ BatchTime::Estimated {
                lo: lower,
                hi: upper,
                ..
            } if lower >= lo && upper <= hi => Ok(((lo, hi) != (lower, upper)).then(|| t.into())),
            _ => Err(Denied),
        }
    }
}

pub(in super::super) async fn refresh_times(
    pool: &PgPool,
    permit: &AdapterPermit<'_>,
    max_payload: usize,
    worker: &impl HistoricalTurn,
) -> Result<(), Failure> {
    let estimated = CanroverBatch::estimated(pool, permit)
        .await
        .map_err(authorization)?;
    for (boot, sequence) in estimated {
        correct(
            pool,
            permit,
            boot,
            sequence,
            CanroverCorrection::Clock,
            max_payload,
            worker,
        )
        .await?;
    }
    Ok(())
}

pub(in super::super) async fn correct(
    pool: &PgPool,
    permit: &AdapterPermit<'_>,
    boot: NonZeroU32,
    sequence: u32,
    correction: CanroverCorrection,
    max_payload: usize,
    worker: &impl HistoricalTurn,
) -> Result<u32, Failure> {
    let source = CanroverBatch::load(pool, permit, boot, sequence)
        .await
        .map_err(authorization)?;
    let mapping = permit.mapping();
    let host = profile(mapping, max_payload);
    let BootEvidence::Identified(record) = host
        .normaliser_evidence(source.topic(), source.publication())
        .map_err(|_| Rejected)?
    else {
        return Err(Rejected);
    };
    if record.content() != EventContent::Battery
        || record.identity().boot() != boot
        || record.identity().sequence() != sequence
        || record.stable().as_bytes() != source.stable()
    {
        return Err(Rejected);
    }
    let input = if source.topic().ends_with("/recover") {
        source.stable()
    } else {
        source.publication()
    };
    let catalogue = correction.select(source.catalogue())?;
    let (request, response) = worker
        .interpret(&mapping.route.release, input, catalogue)
        .await?;
    if request.unread != input {
        return Err(Rejected);
    }
    let proposal = serde_json::to_value(&response).map_err(|_| Rejected)?;
    let batch = host
        .interpret_battery(catalogue, &request, response)
        .map_err(|_| Rejected)?;
    let (clock, _, age) = record.battery_time().ok_or(Rejected)?;
    source
        .correct(|rev, mut projection, candidate| {
            let body = &mut projection.body;
            let context = &mut projection.context;
            let current_catalogue = body.get("cat").and_then(Value::as_str).ok_or(Denied)?;
            let changed_catalogue = current_catalogue != catalogue.hash();
            let stale_clock_replay = correction == CanroverCorrection::Clock && changed_catalogue;
            if stale_clock_replay {
                return Err(MqttAuthorizationError::Unavailable);
            }
            let saved = context.get_mut("resolution").ok_or(Denied)?;
            let previous = serde_json::from_value(saved.take()).map_err(|_| Denied)?;
            let Some(resolution) = correction.resolution(previous, candidate, changed_catalogue)?
            else {
                return Ok(None);
            };
            *body.get_mut("rev").ok_or(Denied)? = json!(rev.checked_add(1).ok_or(Denied)?);
            *body.get_mut("cat").ok_or(Denied)? = json!(catalogue.hash());
            *body.get_mut("frames").ok_or(Denied)? =
                Value::Array(messages::frames(batch.frames(), &resolution));
            *body.get_mut("samples").ok_or(Denied)? =
                Value::Array(messages::samples(batch.samples()));
            *body.get_mut("t0").ok_or(Denied)? = json!(resolution.t0);
            *body.get_mut("tq").ok_or(Denied)? = messages::time_quality(&resolution, clock, age);
            *saved = json!(resolution);
            *context.get_mut("worker").ok_or(Denied)? = proposal;
            wire::check_revision_size(body).map_err(|_| Denied)?;
            Ok(Some(projection))
        })
        .await
        .map_err(authorization)
}
