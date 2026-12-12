use std::{
    convert::Infallible,
    future::{Future, ready},
};

use fleetiq_domain::{
    AssetId, DefinitionName, DefinitionVersion, DeviceEndpointId, EffectiveInterval,
    PropertyDefinition, PropertyDefinitionId, PropertyDefinitionRef, PropertyValueKind,
    RecordRevision, RecordedRevision, SignalBinding, SignalBindingId, SignalSource, SignalTarget,
    SourceSignalId, TenantId, UnitId, UnixTimeMillis,
};
use fleetiq_telemetry::{
    AcceptedMessageId, DecodedMeasurement, DecodedObservation, DecodedObservationId, DecodedValue,
    ObservationQuality, ObservationTimes, ProtocolPackageId, ProtocolPackageRef,
    ProtocolPackageVersion,
};

use super::{AssetPropertyChange, AssetPropertyChangeError, EventTimeBasis};
use crate::{
    BoundObservation, PropertyDefinitionView, ResolutionContext, ResolutionOutcome,
    SignalBindingResolver, SignalBindingSnapshotQuery, SignalBindingView,
};

#[tokio::test]
async fn selects_device_time_without_losing_semantic_or_source_lineage() {
    let bound = bound_observation(Some(instant(1_000))).await;

    let change = AssetPropertyChange::new(bound, EventTimeBasis::DeviceRecorded)
        .expect("device time should be available");

    assert_eq!(change.event_at(), instant(1_000));
    assert_eq!(change.event_time_basis(), EventTimeBasis::DeviceRecorded);
    assert_eq!(
        change.id().observation_id(),
        change.bound_observation().id()
    );
    assert_eq!(change.id().binding_id().as_str(), "binding-1");
    assert_eq!(change.id().binding_revision().get(), 3);
    assert_eq!(change.tenant_id().as_str(), "tenant-a");
    assert_eq!(change.target().asset_id().as_str(), "motor-1");
    assert_eq!(change.target().property().id().as_str(), "rotational.speed");
    assert_eq!(change.value(), &DecodedValue::Integer(1_720));
    assert_eq!(change.unit().map(UnitId::as_str), Some("rpm"));
    assert_eq!(change.quality(), ObservationQuality::Good);
    assert_eq!(
        change.bound_observation().binding().binding_id().as_str(),
        "binding-1"
    );
}

#[tokio::test]
async fn receipt_time_remains_an_explicit_choice_when_device_time_exists() {
    let bound = bound_observation(Some(instant(1_000))).await;

    let change = AssetPropertyChange::new(bound, EventTimeBasis::ReceivedAt)
        .expect("receipt time should always be available");

    assert_eq!(change.event_at(), instant(1_100));
    assert_eq!(change.event_time_basis(), EventTimeBasis::ReceivedAt);
    assert_eq!(
        change
            .bound_observation()
            .observation()
            .device_recorded_at(),
        Some(instant(1_000))
    );
}

#[tokio::test]
async fn rejects_device_time_selection_when_the_evidence_is_absent() {
    let result = AssetPropertyChange::new(
        bound_observation(None).await,
        EventTimeBasis::DeviceRecorded,
    );

    assert_eq!(
        result,
        Err(AssetPropertyChangeError::MissingDeviceRecordedTime)
    );
}

#[tokio::test]
async fn receipt_time_is_available_without_a_device_timestamp() {
    let change =
        AssetPropertyChange::new(bound_observation(None).await, EventTimeBasis::ReceivedAt)
            .expect("receipt time should always be available");

    assert_eq!(change.event_at(), instant(1_100));
    assert_eq!(
        change
            .bound_observation()
            .observation()
            .device_recorded_at(),
        None
    );
}

#[tokio::test]
async fn corrected_binding_revision_produces_a_distinct_change_identity() {
    let original = AssetPropertyChange::new(
        bound_observation_with_revision(Some(instant(1_000)), 3).await,
        EventTimeBasis::DeviceRecorded,
    )
    .expect("device time should be available");
    let corrected = AssetPropertyChange::new(
        bound_observation_with_revision(Some(instant(1_000)), 4).await,
        EventTimeBasis::DeviceRecorded,
    )
    .expect("device time should be available");

    assert_ne!(original.id(), corrected.id());
    assert_eq!(
        original.id().observation_id(),
        corrected.id().observation_id()
    );
}

#[tokio::test]
async fn coincident_timestamps_have_distinct_ids_for_each_basis() {
    let bound = bound_observation(Some(instant(1_100))).await;
    let device = AssetPropertyChange::new(bound.clone(), EventTimeBasis::DeviceRecorded).unwrap();
    let receipt = AssetPropertyChange::new(bound, EventTimeBasis::ReceivedAt).unwrap();

    assert_eq!(device.event_at(), instant(1_100));
    assert_eq!(receipt.event_at(), instant(1_100));
    assert_eq!(
        device.id().event_time_basis(),
        EventTimeBasis::DeviceRecorded
    );
    assert_eq!(receipt.id().event_time_basis(), EventTimeBasis::ReceivedAt);
    assert_ne!(device.id(), receipt.id());
}

async fn bound_observation(device_recorded_at: Option<UnixTimeMillis>) -> BoundObservation {
    bound_observation_with_revision(device_recorded_at, 3).await
}

async fn bound_observation_with_revision(
    device_recorded_at: Option<UnixTimeMillis>,
    binding_revision: u64,
) -> BoundObservation {
    let package = ProtocolPackageRef::new(
        ProtocolPackageId::new("example.protocol").expect("valid package ID"),
        ProtocolPackageVersion::new("1").expect("valid package version"),
    );
    let observation = DecodedObservation::new(
        DecodedObservationId::new(
            AcceptedMessageId::new("message-1").expect("valid message ID"),
            package,
            0,
        ),
        TenantId::new("tenant-a").expect("valid tenant ID"),
        SignalSource::new(
            AssetId::new("gateway-1").expect("valid device asset ID"),
            DeviceEndpointId::new("can-primary").expect("valid endpoint ID"),
            SourceSignalId::new("motor.speed").expect("valid signal ID"),
        ),
        DecodedMeasurement::new(
            DecodedValue::Integer(1_720),
            Some(UnitId::new("rpm").expect("valid unit ID")),
            ObservationQuality::Good,
        )
        .expect("numeric measurement with a unit should be valid"),
        ObservationTimes::new(device_recorded_at, instant(1_100)),
    );

    let reference = PropertyDefinitionRef::new(
        PropertyDefinitionId::new("rotational.speed").expect("valid property ID"),
        DefinitionVersion::new(2).expect("valid definition version"),
    );
    let binding = SignalBinding::new(
        observation.tenant_id().clone(),
        SignalBindingId::new("binding-1").expect("valid binding ID"),
        RecordedRevision::new(
            RecordRevision::new(binding_revision).expect("valid binding revision"),
            instant(1_200),
        ),
        observation.source().clone(),
        SignalTarget::new(
            AssetId::new("motor-1").expect("valid target asset ID"),
            reference.clone(),
        ),
        EffectiveInterval::new(instant(1_000), None).expect("valid effective interval"),
    );
    let property = PropertyDefinition::new(
        reference,
        DefinitionName::new("Rotational speed").expect("valid definition name"),
        PropertyValueKind::Integer,
        Some(UnitId::new("rpm").expect("valid unit ID")),
    )
    .expect("valid property definition");

    let outcome = SignalBindingResolver::new(BindingView(binding), DefinitionView(property))
        .resolve(
            observation,
            ResolutionContext::new(instant(1_000), instant(1_200)),
        )
        .await
        .expect("test views should be available");
    let ResolutionOutcome::Bound(bound) = outcome else {
        panic!("test observation should bind");
    };
    bound
}

struct BindingView(SignalBinding);

impl SignalBindingView for BindingView {
    type Error = Infallible;

    fn find_for_source(
        &self,
        _tenant_id: &TenantId,
        _source: &SignalSource,
        _query: SignalBindingSnapshotQuery,
    ) -> impl Future<Output = Result<Vec<SignalBinding>, Self::Error>> + Send {
        ready(Ok(vec![self.0.clone()]))
    }
}

struct DefinitionView(PropertyDefinition);

impl PropertyDefinitionView for DefinitionView {
    type Error = Infallible;

    fn find_property<'a>(
        &'a self,
        _tenant_id: &'a TenantId,
        _reference: &'a PropertyDefinitionRef,
    ) -> impl Future<Output = Result<Option<PropertyDefinition>, Self::Error>> + Send + 'a {
        ready(Ok(Some(self.0.clone())))
    }
}

const fn instant(value: i64) -> UnixTimeMillis {
    UnixTimeMillis::new(value)
}
