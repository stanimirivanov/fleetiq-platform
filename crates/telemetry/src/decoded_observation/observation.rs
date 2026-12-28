use fleetiq_domain::{
    DeviceEndpointId, SignalSource, SourceSignalId, TenantId, UnitId, UnixTimeMillis,
};

use crate::AcceptedMessage;

use super::{
    DecodedMeasurement, DecodedObservationId, DecodedValue, ObservationQuality, ProtocolPackageRef,
};

/// UTC conversion of a device acquisition recorded in boot-relative ticks.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ResolvedAcquisition {
    /// Bounded estimate without a device clock anchor.
    Estimated(UnixTimeMillis),
    /// Conversion using an accepted device clock anchor.
    Anchored(UnixTimeMillis),
}

/// Source timestamps and any independently resolved boot-relative acquisition.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ObservationTimes {
    device_recorded_at: Option<UnixTimeMillis>,
    received_at: UnixTimeMillis,
    resolved: Option<ResolvedAcquisition>,
}

impl ObservationTimes {
    /// Constructs source-message timestamp evidence.
    pub const fn new(
        device_recorded_at: Option<UnixTimeMillis>,
        received_at: UnixTimeMillis,
    ) -> Self {
        Self {
            device_recorded_at,
            received_at,
            resolved: None,
        }
    }

    /// Retains a resolved acquisition separately from the absent device UTC.
    pub const fn from_resolution(
        resolved: ResolvedAcquisition,
        received_at: UnixTimeMillis,
    ) -> Self {
        Self {
            device_recorded_at: None,
            received_at,
            resolved: Some(resolved),
        }
    }

    /// Returns the timestamp reported by the device, when available.
    pub const fn device_recorded_at(self) -> Option<UnixTimeMillis> {
        self.device_recorded_at
    }

    /// Returns when the host received the source message.
    pub const fn received_at(self) -> UnixTimeMillis {
        self.received_at
    }
}

/// One typed output from a protocol package before asset-property binding.
///
/// `device_recorded_at` preserves an optional timestamp reported by the device.
/// `received_at` independently records when the host received the source
/// message. This contract does not choose an event time or infer a missing
/// device timestamp; those decisions require an explicit downstream policy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodedObservation {
    id: DecodedObservationId,
    tenant_id: TenantId,
    source: SignalSource,
    measurement: DecodedMeasurement,
    times: ObservationTimes,
}

impl DecodedObservation {
    /// Constructs fresh decoder output using provenance from one accepted frame.
    ///
    /// The output index must be the stable position for this frame and release.
    pub fn from_accepted_message(
        message: &AcceptedMessage,
        output_index: u32,
        endpoint_id: DeviceEndpointId,
        signal_id: SourceSignalId,
        measurement: DecodedMeasurement,
        device_recorded_at: Option<UnixTimeMillis>,
    ) -> Self {
        Self::new(
            message.decoded_observation_id(output_index),
            message.tenant_id().clone(),
            SignalSource::new(message.device_asset_id().clone(), endpoint_id, signal_id),
            measurement,
            ObservationTimes::new(device_recorded_at, message.received_at()),
        )
    }

    /// Reconstructs an observation from its validated historical evidence.
    ///
    /// Callers must verify that the message identity in `id`, tenant, source
    /// device, and host receipt time describe the same accepted frame. The
    /// decoder release in `id` may differ from the frame's original package
    /// for a persisted reinterpretation. Use [`Self::from_accepted_message`]
    /// when assembling fresh output for the frame's pinned release.
    pub const fn new(
        id: DecodedObservationId,
        tenant_id: TenantId,
        source: SignalSource,
        measurement: DecodedMeasurement,
        times: ObservationTimes,
    ) -> Self {
        Self {
            id,
            tenant_id,
            source,
            measurement,
            times,
        }
    }

    /// Returns the stable replay identity of this decoder output.
    pub const fn id(&self) -> &DecodedObservationId {
        &self.id
    }

    /// Returns the tenant established by device admission.
    pub const fn tenant_id(&self) -> &TenantId {
        &self.tenant_id
    }

    /// Returns the device, endpoint, and signal selected by the decoder.
    pub const fn source(&self) -> &SignalSource {
        &self.source
    }

    /// Returns the typed source value before conversion or semantic binding.
    pub const fn value(&self) -> &DecodedValue {
        self.measurement.value()
    }

    /// Returns the unit declared by the protocol package, when present.
    pub const fn source_unit(&self) -> Option<&UnitId> {
        self.measurement.source_unit()
    }

    /// Returns the source-reported quality of the decoded value.
    pub const fn quality(&self) -> ObservationQuality {
        self.measurement.quality()
    }

    /// Returns the timestamp reported by the device, when available.
    pub const fn device_recorded_at(&self) -> Option<UnixTimeMillis> {
        self.times.device_recorded_at()
    }

    /// Returns when the host received the source message.
    pub const fn received_at(&self) -> UnixTimeMillis {
        self.times.received_at()
    }

    /// Returns the independent UTC conversion of boot-relative ticks, if any.
    pub const fn resolved_acquisition(&self) -> Option<ResolvedAcquisition> {
        self.times.resolved
    }

    /// Returns the exact package release that produced this output.
    pub const fn decoded_by(&self) -> &ProtocolPackageRef {
        self.id.decoded_by()
    }
}
