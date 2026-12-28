//! Evidence remains attached to the original request. No bare projection
//! can establish a catalogue revision, authorization or durable acceptance.
use super::{
    BootProfile, EventIdentity, Format, InvalidTurn, Map, Mismatch, QueueRing, Rejection,
    StableBytes,
};
use crate::battery::{self, Frame, Reading, Sample, Value};
use fleetiq_protocol_sdk::{
    DecodedOutput, DecodedValue, ObservationQuality, UnitId, UnixTimeMillis,
    live_wire::{LiveRequest, LiveResponse, LiveTurn},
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

    /// Original time evidence, independent of publication and receipt.
    /// # Errors
    /// Denies inconsistent acquisition fields.
    pub fn acquisition(&self) -> Result<(&str, i64, Option<u32>), Rejection> {
        acquisition(self.stable.as_bytes())
    }

    /// Encode only after live `QoS` 1 custody has been confirmed.
    pub fn accepted_receipt(&self) -> Vec<u8> {
        self.identity
            .receipt(super::ReceiptOutcome::Accepted, &self.stable)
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

    /// Keep the v1 fields of a committed position with their original
    /// precision. Unknown extensions remain in the private source only.
    /// # Errors
    /// Rejects invalid CBOR or a missing fix indicator.
    pub fn normaliser_position(bytes: &[u8]) -> Result<Vec<u8>, Rejection> {
        let mut map = Map::parse(bytes).ok_or(Format)?;
        if !matches!(map.number("fix"), Some(0 | 2 | 3)) {
            return Err(Format);
        }
        map.retain(&["t", "lat", "lon", "alt", "spd", "cog", "fix", "sat", "hdop"]);
        Ok(StableBytes::from_map(&map)?.0)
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

fn acquisition(stable: &[u8]) -> Result<(&str, i64, Option<u32>), Rejection> {
    let map = Map::parse(stable).ok_or(Format)?;
    let quality = Map::parse(map.get("tq").ok_or(Format)?).ok_or(Format)?;
    let base = map
        .unsigned("t0")
        .or_else(|| map.unsigned("m0"))
        .ok_or(Format)?;
    Ok((
        quality.text("src").ok_or(Format)?,
        i64::try_from(base).map_err(|_| Format)?,
        quality.number("age"),
    ))
}

impl super::BootRecord<'_> {
    /// Original clock projection for an identified telemetry winner only.
    #[must_use]
    pub fn battery_time(&self) -> Option<(&str, i64, Option<u32>)> {
        if self.content() != super::EventContent::Battery {
            return None;
        }
        acquisition(self.stable().as_bytes()).ok()
    }
}

impl BootProfile<'_> {
    /// Reinterpret a retained frame using the commissioned artifact and
    /// a host-selected catalogue. The caller must match the request bytes
    /// against the original publication or verified recovery input.
    /// # Errors
    /// Rejects unverified inputs, changed package state, effects or any
    /// disagreement with the complete ordered interpretation.
    pub fn interpret_battery<'a>(
        &self,
        catalogue: battery::Catalogue,
        request: &'a LiveRequest,
        response: LiveResponse,
    ) -> Result<battery::Batch<'a>, Rejection> {
        let turn = response.turn.ok_or(InvalidTurn)?;
        let selector = catalogue.selector();
        self.verify_invocation(request, response.execution, turn.consumed, selector)?;
        let map = Map::publication(&request.unread).ok_or(Format)?;
        let batch = self.decode_battery(&map, catalogue)?;
        verify_outputs(&batch, turn, selector)?;
        Ok(batch)
    }

    /// Verify a normal recovery wrapper and its exact isolated T input.
    /// The approved pin supplies neither a history flag nor publication time.
    /// # Errors
    /// Rejects invalid wrapping, stored bytes and any substituted input.
    pub fn validate_recovered_battery<'a>(
        &'a self,
        topic: &str,
        wrapper: &[u8],
        request: &'a LiveRequest,
        response: LiveResponse,
    ) -> Result<BatteryEvidence<'a>, Rejection> {
        let super::BootEvidence::Identified(record) = self.normaliser_evidence(topic, wrapper)?
        else {
            return Err(Format);
        };
        if !topic.ends_with("/recover")
            || record.content() != super::EventContent::Battery
            || request.unread != record.stable().as_bytes()
        {
            return Err(Mismatch);
        }
        let turn = response.turn.ok_or(InvalidTurn)?;
        self.verify_execution(request, response.execution, turn.consumed)?;
        let map = Map::publication(&request.unread).ok_or(Format)?;
        self.verify_samples(&request.unread, &map, TelemetryDelivery::Live, turn)
    }

    /// Check a decoded proposal for a demonstrably damaged publication.
    /// No sample, original identity or receipt can escape this path.
    /// # Errors
    /// Denies intact publications or any unverifiable proposal.
    pub fn discard_damaged_turn(
        &self,
        topic: &str,
        request: &LiveRequest,
        response: LiveResponse,
    ) -> Result<(), Rejection> {
        let damaged = match self.suffix(topic) {
            Some("status" | "meta") => self.snapshot_with_alarms(topic, &request.unread).is_err(),
            _ => matches!(
                self.normaliser_evidence(topic, &request.unread)?,
                super::BootEvidence::Damaged { .. }
            ),
        };
        if !damaged {
            return Err(Mismatch);
        }
        let turn = response.turn.ok_or(InvalidTurn)?;
        self.verify_request(topic, request, response.execution, turn.consumed)?;
        let map = Map::publication(&request.unread).ok_or(Format)?;
        let batch = battery::decode(&map, battery::Catalogue::Original).ok_or(Format)?;
        verify_outputs(&batch, turn, &[]).map(drop)
    }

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
        let map = Map::publication(&request.unread).ok_or(Format)?;
        let delivery = match (self.suffix(topic), qos, retained, map.get("h")) {
            (Some("tlm/live"), 1, false, None) => TelemetryDelivery::Live,
            (Some("tlm/live"), 0, false, None) => TelemetryDelivery::LiveCopy,
            (Some("tlm/hist"), 1, false, Some([0xf5])) => TelemetryDelivery::History,
            _ => return Err(Mismatch),
        };
        self.verify_samples(&request.unread, &map, delivery, turn)
    }

    fn decode_battery<'a>(
        &self,
        map: &Map<'a>,
        catalogue: battery::Catalogue,
    ) -> Result<battery::Batch<'a>, Rejection> {
        if map.text("org").is_some_and(|org| org != self.org)
            || map.text("did").is_some_and(|did| did != self.did)
        {
            return Err(Mismatch);
        }
        battery::decode(map, catalogue).ok_or(Format)
    }

    fn verify_samples<'a>(
        &'a self,
        frame: &'a [u8],
        map: &Map<'a>,
        delivery: TelemetryDelivery,
        turn: LiveTurn,
    ) -> Result<BatteryEvidence<'a>, Rejection> {
        let batch = self.decode_battery(map, battery::Catalogue::Original)?;
        let observations = verify_outputs(&batch, turn, &[])?;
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
            publication: frame,
            stable: StableBytes::from_map(map)?,
            monotonic_ms: map.number("m0"),
            position: map.get("pos"),
            batch,
            observations,
        })
    }
}

fn verify_outputs(
    batch: &battery::Batch<'_>,
    turn: LiveTurn,
    initial_state: &[u8],
) -> Result<Vec<DecodedOutput>, Rejection> {
    if turn.identity.is_some() || turn.state != initial_state || !turn.replies.is_empty() {
        return Err(InvalidTurn);
    }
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
    Ok(observations)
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

use battery::equipment::{Clock, Equipment, Schedule, Template};

impl Equipment<'_> {
    /// Restore one previously committed T decision on a private timeline.
    /// The caller must supply the original admitted evidence in commit order,
    /// including the actual first clock and matched schedule. This historical
    /// path cannot produce a live proof, a receipt or pending work.
    /// # Errors
    /// Rejects inconsistent inputs, incompatible execution and exhausted state.
    pub fn restore(
        &mut self,
        topic: &str,
        publication: &[u8],
        qos: u8,
        response: LiveResponse,
        clock: Option<Clock>,
        template: Option<Template<'_>>,
    ) -> Result<(), Rejection> {
        let profile = self.profile;
        let super::BootEvidence::Identified(record) =
            profile.normaliser_evidence(topic, publication)?
        else {
            return Err(Format);
        };
        let turn = response.turn.ok_or(InvalidTurn)?;
        let frame = if topic.ends_with("/recover") {
            record.stable().as_bytes()
        } else {
            publication
        };
        if response.execution != fleetiq_protocol_sdk::replay_wire::replay_fingerprint()
            || turn.consumed != frame.len()
            || record.identity().queue_ring() != QueueRing::Telemetry
        {
            return Err(InvalidTurn);
        }
        let _historical = match (record.content(), clock) {
            (super::EventContent::Battery, Some(clock)) => {
                let delivery = match (qos, record.history()) {
                    (0, false) if topic.ends_with("/tlm/live") => TelemetryDelivery::LiveCopy,
                    (1, false) => TelemetryDelivery::Live,
                    (1, true) => TelemetryDelivery::History,
                    _ => return Err(Mismatch),
                };
                let map = Map::publication(frame).ok_or(Format)?;
                let batch = profile.verify_samples(frame, &map, delivery, turn)?;
                let schedule = template
                    .map(|t| Schedule::restore(batch.identity().boot(), t).ok_or(Format))
                    .transpose()?;
                self.apply(&batch, clock, schedule.as_ref())
            }
            (super::EventContent::Application, None)
                if qos == 1
                    && template.is_none()
                    && turn.identity.is_none()
                    && turn.outputs.is_empty()
                    && turn.replies.is_empty()
                    && turn.state.is_empty() =>
            {
                self.include_diagnostic(&super::BootEvent {
                    identity: record.identity(),
                    history: record.history(),
                    publication,
                    stable: StableBytes(record.stable().as_bytes().to_vec()),
                })
            }
            _ => return Err(Mismatch),
        }
        .map_err(|_| Format)?;
        Ok(())
    }
}
