use std::{error::Error, fmt};

use fleetiq_domain::{
    RecordRevision, SignalBindingId, SignalTarget, TenantId, UnitId, UnixTimeMillis,
};
use fleetiq_telemetry::{
    DecodedObservation, DecodedObservationId, DecodedValue, ObservationQuality, ResolvedAcquisition,
};

use crate::BoundObservation;

/// Identifies which preserved timestamp was selected as event time.
///
/// Selection is an explicit caller policy. The change contract does not infer
/// whether a device clock is trustworthy or whether receipt time is a suitable
/// fallback.
///
/// The semantic history processor uses the selected timestamp as its binding
/// effective time. [`AssetPropertyChange::new`] accepts a bound observation
/// with an independently chosen binding effective time.
///
/// # Examples
///
/// ```
/// use fleetiq_domain::UnixTimeMillis;
/// use fleetiq_semantics::{AssetPropertyChangeError, EventTimeBasis};
/// # use fleetiq_domain::{
/// #     AssetId, DeviceEndpointId, PropertyValue, SignalSource, SourceSignalId, TenantId,
/// # };
/// # use fleetiq_telemetry::{
/// #     AcceptedMessageId, DecodedMeasurement, DecodedObservation, DecodedObservationId,
/// #     ObservationQuality, ObservationTimes, ProtocolPackageId, ProtocolPackageRef,
/// #     ProtocolPackageVersion,
/// # };
/// #
/// # fn observation(device: Option<UnixTimeMillis>, received: UnixTimeMillis) -> DecodedObservation {
/// #     DecodedObservation::new(
/// #         DecodedObservationId::new(
/// #             AcceptedMessageId::new("message-1").unwrap(),
/// #             ProtocolPackageRef::new(
/// #                 ProtocolPackageId::new("example.protocol").unwrap(),
/// #                 ProtocolPackageVersion::new("1").unwrap(),
/// #             ),
/// #             0,
/// #         ),
/// #         TenantId::new("tenant-1").unwrap(),
/// #         SignalSource::new(
/// #             AssetId::new("gateway-1").unwrap(),
/// #             DeviceEndpointId::new("can").unwrap(),
/// #             SourceSignalId::new("motor.speed").unwrap(),
/// #         ),
/// #         DecodedMeasurement::new(PropertyValue::Integer(1200), None, ObservationQuality::Good)
/// #             .unwrap(),
/// #         ObservationTimes::new(device, received),
/// #     )
/// # }
///
/// let device = UnixTimeMillis::new(1_000);
/// let received = UnixTimeMillis::new(1_100);
/// let recorded = observation(Some(device), received);
/// assert_eq!(EventTimeBasis::DeviceRecorded.select(&recorded), Ok(device));
/// assert_eq!(EventTimeBasis::ReceivedAt.select(&recorded), Ok(received));
///
/// let without_device_time = observation(None, received);
/// assert_eq!(
///     EventTimeBasis::DeviceRecorded.select(&without_device_time),
///     Err(AssetPropertyChangeError::MissingDeviceRecordedTime),
/// );
/// assert_eq!(EventTimeBasis::ReceivedAt.select(&without_device_time), Ok(received));
/// ```
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EventTimeBasis {
    /// Use the timestamp reported by the device.
    DeviceRecorded,
    /// Use the time at which the host received the complete framed message.
    ReceivedAt,
    /// Use the bounded estimate for a boot-relative acquisition.
    Estimated,
    /// Use the conversion from the device's boot clock anchor.
    Anchored,
}

impl EventTimeBasis {
    /// Canonical name in semantic history, ordered by UTF-8 bytes for ties.
    pub const fn name(self) -> &'static str {
        match self {
            Self::DeviceRecorded => "device_recorded",
            Self::ReceivedAt => "received_at",
            Self::Estimated => "estimated",
            Self::Anchored => "anchored",
        }
    }

    /// Parses an exact semantic history basis without fallback.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "device_recorded" => Some(Self::DeviceRecorded),
            "received_at" => Some(Self::ReceivedAt),
            "estimated" => Some(Self::Estimated),
            "anchored" => Some(Self::Anchored),
            _ => None,
        }
    }

    /// Selects the event time from the observation's preserved timestamps.
    ///
    /// # Errors
    ///
    /// Returns [`AssetPropertyChangeError::MissingDeviceRecordedTime`] when
    /// [`Self::DeviceRecorded`] was selected and the device supplied no time.
    /// A missing or different boot clock conversion returns
    /// [`AssetPropertyChangeError::MissingResolution`].
    pub fn select(
        self,
        observation: &DecodedObservation,
    ) -> Result<UnixTimeMillis, AssetPropertyChangeError> {
        match self {
            Self::DeviceRecorded => observation
                .device_recorded_at()
                .ok_or(AssetPropertyChangeError::MissingDeviceRecordedTime),
            Self::ReceivedAt => Ok(observation.received_at()),
            Self::Estimated | Self::Anchored => match (self, observation.resolved_acquisition()) {
                (Self::Estimated, Some(ResolvedAcquisition::Estimated(at)))
                | (Self::Anchored, Some(ResolvedAcquisition::Anchored(at))) => Ok(at),
                _ => Err(AssetPropertyChangeError::MissingResolution),
            },
        }
    }
}

/// Deterministically identifies one semantic interpretation of an observation.
///
/// Binding provenance distinguishes a corrected attribution from the
/// interpretation produced by an earlier binding revision. The event-time
/// basis distinguishes policy choices even when both timestamps coincide.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct AssetPropertyChangeId {
    observation_id: DecodedObservationId,
    binding_id: SignalBindingId,
    binding_revision: RecordRevision,
    event_time_basis: EventTimeBasis,
}

impl AssetPropertyChangeId {
    fn new(bound_observation: &BoundObservation, event_time_basis: EventTimeBasis) -> Self {
        Self::from_parts(
            bound_observation.id().clone(),
            bound_observation.binding().binding_id().clone(),
            bound_observation.binding().revision(),
            event_time_basis,
        )
    }

    /// Reconstructs an exact interpretation identity from validated parts.
    ///
    /// This is useful for immutable-history reads, where the caller knows the
    /// source output and binding revision but has not loaded their content.
    pub fn from_parts(
        observation_id: DecodedObservationId,
        binding_id: SignalBindingId,
        binding_revision: RecordRevision,
        event_time_basis: EventTimeBasis,
    ) -> Self {
        Self {
            observation_id,
            binding_id,
            binding_revision,
            event_time_basis,
        }
    }

    /// Returns the immutable decoded observation being interpreted.
    pub const fn observation_id(&self) -> &DecodedObservationId {
        &self.observation_id
    }

    /// Returns the stable signal-binding identity used for attribution.
    pub const fn binding_id(&self) -> &SignalBindingId {
        &self.binding_id
    }

    /// Returns the exact signal-binding revision used for attribution.
    pub const fn binding_revision(&self) -> RecordRevision {
        self.binding_revision
    }

    /// Returns the timestamp basis used by this interpretation.
    pub const fn event_time_basis(&self) -> EventTimeBasis {
        self.event_time_basis
    }
}

/// One semantically attributed asset-property update candidate.
///
/// The change preserves the complete bound observation and makes its selected
/// event time explicit. It represents an observed value for downstream history,
/// state projection, and calculation; it does not assert that the value differs
/// from a previously stored value or that it is eligible to replace latest
/// state. Source authority, quality acceptance, ordering, and freshness remain
/// downstream policies.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetPropertyChange {
    id: AssetPropertyChangeId,
    bound_observation: BoundObservation,
    event_at: UnixTimeMillis,
}

impl AssetPropertyChange {
    /// Creates an asset-property change using one preserved timestamp.
    ///
    /// The selected event time and the binding effective time are independent.
    ///
    /// # Errors
    ///
    /// Returns [`AssetPropertyChangeError::MissingDeviceRecordedTime`] when
    /// [`EventTimeBasis::DeviceRecorded`] is requested for an observation that
    /// does not contain a device timestamp. A missing or different boot clock
    /// conversion returns [`AssetPropertyChangeError::MissingResolution`].
    pub fn new(
        bound_observation: BoundObservation,
        event_time_basis: EventTimeBasis,
    ) -> Result<Self, AssetPropertyChangeError> {
        let event_at = event_time_basis.select(bound_observation.observation())?;

        let id = AssetPropertyChangeId::new(&bound_observation, event_time_basis);

        Ok(Self {
            id,
            bound_observation,
            event_at,
        })
    }

    /// Returns this semantic interpretation's deterministic identity.
    pub const fn id(&self) -> &AssetPropertyChangeId {
        &self.id
    }

    /// Returns the tenant established when the source message was admitted.
    pub const fn tenant_id(&self) -> &TenantId {
        self.bound_observation.observation().tenant_id()
    }

    /// Returns the asset and exact property definition receiving the value.
    pub const fn target(&self) -> &SignalTarget {
        self.bound_observation.target()
    }

    /// Returns the semantically compatible value.
    pub const fn value(&self) -> &DecodedValue {
        self.bound_observation.observation().value()
    }

    /// Returns the canonical unit verified during semantic binding, if any.
    pub const fn unit(&self) -> Option<&UnitId> {
        self.bound_observation.observation().source_unit()
    }

    /// Returns the source-reported quality retained by semantic binding.
    pub const fn quality(&self) -> ObservationQuality {
        self.bound_observation.observation().quality()
    }

    /// Returns the timestamp selected for event-time processing.
    pub const fn event_at(&self) -> UnixTimeMillis {
        self.event_at
    }

    /// Returns which preserved timestamp supplied the event time.
    pub const fn event_time_basis(&self) -> EventTimeBasis {
        self.id.event_time_basis()
    }

    /// Returns the bound observation with complete source and binding lineage.
    pub const fn bound_observation(&self) -> &BoundObservation {
        &self.bound_observation
    }

    /// Consumes the change and returns its bound observation.
    pub fn into_bound_observation(self) -> BoundObservation {
        self.bound_observation
    }
}

/// Describes why an asset-property change cannot use the requested event time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssetPropertyChangeError {
    /// Device time was selected but the decoded observation did not contain it.
    MissingDeviceRecordedTime,
    /// The requested boot clock conversion is unavailable.
    MissingResolution,
}

impl fmt::Display for AssetPropertyChangeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingResolution => {
                formatter.write_str("matching acquisition resolution is unavailable")
            }
            Self::MissingDeviceRecordedTime => {
                formatter.write_str("device-recorded event time is unavailable")
            }
        }
    }
}

impl Error for AssetPropertyChangeError {}

#[cfg(test)]
mod tests;
