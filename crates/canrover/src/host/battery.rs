//! Evidence remains attached to the original request. No bare projection
//! can establish a catalogue revision, authorization or durable acceptance.
use super::{
    BootProfile, EventIdentity, Format, InvalidTurn, Map, Mismatch, QueueRing, Rejection,
    StableBytes,
};
use crate::battery::{self, Frame, Reading, Sample, Value};
use fleetiq_protocol_sdk::{
    DecodedOutput, DecodedValue, ObservationQuality, UnitId, UnixTimeMillis,
    live_wire::{LiveRequest, LiveResponse},
};
use std::num::NonZeroU32;

/// Transport evidence only. No alternative grants a receipt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TelemetryDelivery {
    /// Ordinary live topic, `QoS` 1.
    Live,
    /// Additional live topic copy during backlog, `QoS` 0.
    LiveCopy,
    /// History topic with the backlog flag, `QoS` 1.
    History,
}

/// One verified example-battery v1 batch, pinned to a1 on bus zero.
/// Keep the tenant, device assignment, authorization and arrival alongside it.
#[must_use]
pub struct BatteryEvidence<'a> {
    identity: EventIdentity<'a>,
    delivery: TelemetryDelivery,
    artifact: [u8; 32],
    publication: &'a [u8],
    stable: StableBytes,
    monotonic_ms: Option<u32>,
    position: Option<&'a [u8]>,
    batch: battery::Batch<'a>,
    observations: Vec<DecodedOutput>,
}

impl BatteryEvidence<'_> {
    /// Commissioned organisation and device, T, creating boot and sequence.
    pub fn identity(&self) -> EventIdentity<'_> {
        self.identity
    }

    /// Verified delivery class of this copy.
    pub fn delivery(&self) -> TelemetryDelivery {
        self.delivery
    }

    /// SHA-256 of the host-selected isolated component.
    pub fn artifact_sha256(&self) -> [u8; 32] {
        self.artifact
    }

    /// Complete original bytes including clock evidence, extensions and publication fields.
    pub fn publication(&self) -> &[u8] {
        self.publication
    }

    /// Exact stable comparison bytes.
    pub fn stable(&self) -> &StableBytes {
        &self.stable
    }

    /// Boot-relative base when UTC was unavailable at acquisition.
    pub fn monotonic_ms(&self) -> Option<u32> {
        self.monotonic_ms
    }

    /// Exact CBOR position map, independent of any asset or fix interpretation.
    pub fn position(&self) -> Option<&[u8]> {
        self.position
    }

    /// Frame list in wire order, including short frames and unknown identifiers.
    pub fn frames(&self) -> &[Frame<'_>] {
        &self.batch.frames
    }

    /// Time-ordered readings, including explicit nulls. Absent fields have no sample.
    pub fn samples(&self) -> &[Sample] {
        &self.batch.samples
    }

    /// Verified guest projections in sample order, omitting only nulls.
    pub fn observations(&self) -> &[DecodedOutput] {
        &self.observations
    }
}

impl BootProfile<'_> {
    /// Verify a complete isolated telemetry turn against the unmodified host
    /// request. Call only with an authorized route and the admitted battery
    /// artifact digest. The host supplies the original `QoS` and retain flag.
    /// # Errors
    /// Rejects unsupported deliveries, malformed input, scope conflicts,
    /// incompatible execution and any discrepancy in the ordered proposal.
    pub fn validate_battery<'a>(
        &'a self,
        topic: &str,
        qos: u8,
        retained: bool,
        request: &'a LiveRequest,
        response: LiveResponse,
    ) -> Result<BatteryEvidence<'a>, Rejection> {
        let turn = response.turn.ok_or(InvalidTurn)?;
        self.verify_execution(request, response.execution, turn.consumed)?;
        if turn.identity.is_some() || !turn.state.is_empty() || !turn.replies.is_empty() {
            return Err(InvalidTurn);
        }
        let map = Map::publication(&request.unread).ok_or(Format)?;
        let delivery = match (self.suffix(topic), qos, retained, map.get("h")) {
            (Some("tlm/live"), 1, false, None) => TelemetryDelivery::Live,
            (Some("tlm/live"), 0, false, None) => TelemetryDelivery::LiveCopy,
            (Some("tlm/hist"), 1, false, Some([0xf5])) => TelemetryDelivery::History,
            _ => return Err(Mismatch),
        };
        if map.text("org").is_some_and(|org| org != self.org)
            || map.text("did").is_some_and(|did| did != self.did)
        {
            return Err(Mismatch);
        }
        let batch = battery::decode(&map).ok_or(Format)?;
        let mut proposed = turn.outputs.into_iter();
        let mut observations = Vec::new();
        for sample in &batch.samples {
            let Some(value) = sample.reading.value() else {
                continue;
            };
            let output = proposed
                .next()
                .ok_or(InvalidTurn)?
                .into_output()
                .map_err(|_| InvalidTurn)?;
            let frame = batch.frames.get(sample.frame).ok_or(InvalidTurn)?;
            verify_output(&output, sample, value, frame.recorded_at_ms)?;
            observations.push(output);
        }
        if proposed.next().is_some() {
            return Err(InvalidTurn);
        }
        Ok(BatteryEvidence {
            identity: EventIdentity {
                org: self.org,
                did: self.did,
                ring: QueueRing::Telemetry,
                boot: map.number("b").and_then(NonZeroU32::new).ok_or(Format)?,
                sequence: map.number("sq").ok_or(Format)?,
            },
            delivery,
            artifact: self.artifact_sha256,
            publication: &request.unread,
            stable: StableBytes::from_map(&map)?,
            monotonic_ms: map.number("m0"),
            position: map.get("pos"),
            batch,
            observations,
        })
    }
}

fn verify_output(
    output: &DecodedOutput,
    sample: &Sample,
    value: &Value,
    recorded_at_ms: Option<i64>,
) -> Result<(), Rejection> {
    let quality = match &sample.reading {
        Reading::Good(_) => ObservationQuality::Good,
        Reading::OutOfRange(_) => ObservationQuality::Uncertain,
        Reading::NotAvailable | Reading::SourceError => return Err(InvalidTurn),
    };
    let matches_value = match (value, output.value()) {
        (Value::Integer(n), DecodedValue::Integer(actual)) => n == actual,
        (Value::Decimal(text), DecodedValue::Decimal(actual)) => text == &actual.to_string(),
        _ => false,
    };
    if !matches_value
        || output.endpoint_id().as_str() != battery::SLOT
        || output.signal_id().as_str() != sample.signal.key
        || output.source_unit().map(UnitId::as_str) != Some(sample.signal.unit)
        || output.device_recorded_at().map(UnixTimeMillis::get) != recorded_at_ms
        || output.quality() != quality
    {
        return Err(InvalidTurn);
    }
    Ok(())
}
