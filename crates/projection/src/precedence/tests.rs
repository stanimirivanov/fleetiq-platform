use std::cmp::Ordering;

use fleetiq_domain::{
    AssetId, DefinitionVersion, DeviceEndpointId, PropertyDefinitionId, PropertyDefinitionRef,
    PropertyValue, RecordRevision, SignalBindingId, SignalSource, SignalTarget, SourceSignalId,
    TenantId, UnitId, UnixTimeMillis,
};
use fleetiq_history::StoredPropertyChange;
use fleetiq_semantics::{AssetPropertyChangeId, EventTimeBasis, ResolutionContext};
use fleetiq_telemetry::{
    AcceptedMessageId, DecodedMeasurement, DecodedObservation, DecodedObservationId,
    ObservationQuality, ObservationTimes, ProtocolPackageId, ProtocolPackageRef,
    ProtocolPackageVersion,
};

use crate::compare_precedence;

struct Change {
    message: &'static str,
    package: &'static str,
    package_version: &'static str,
    output: u32,
    binding: &'static str,
    revision: u64,
    basis: EventTimeBasis,
    event_at: i64,
    received_at: i64,
}

const BASE: Change = Change {
    message: "message-10",
    package: "vendor.package-10",
    package_version: "10",
    output: 9,
    binding: "binding-10",
    revision: 9,
    basis: EventTimeBasis::DeviceRecorded,
    event_at: 1000,
    received_at: 1000,
};

impl Change {
    fn stored(self) -> StoredPropertyChange {
        let source = DecodedObservationId::new(
            AcceptedMessageId::new(self.message).unwrap(),
            ProtocolPackageRef::new(
                ProtocolPackageId::new(self.package).unwrap(),
                ProtocolPackageVersion::new(self.package_version).unwrap(),
            ),
            self.output,
        );
        let id = AssetPropertyChangeId::from_parts(
            source.clone(),
            SignalBindingId::new(self.binding).unwrap(),
            RecordRevision::new(self.revision).unwrap(),
            self.basis,
        );
        let event_at = UnixTimeMillis::new(self.event_at);
        let observation = DecodedObservation::new(
            source,
            TenantId::new("tenant-a").unwrap(),
            SignalSource::new(
                AssetId::new("gateway-1").unwrap(),
                DeviceEndpointId::new("can-primary").unwrap(),
                SourceSignalId::new("bus.voltage").unwrap(),
            ),
            DecodedMeasurement::new(
                PropertyValue::Integer(48),
                Some(UnitId::new("volt").unwrap()),
                ObservationQuality::Good,
            )
            .unwrap(),
            ObservationTimes::new(Some(event_at), UnixTimeMillis::new(self.received_at)),
        );
        let target = SignalTarget::new(
            AssetId::new("asset-a").unwrap(),
            PropertyDefinitionRef::new(
                PropertyDefinitionId::new("electrical.voltage").unwrap(),
                DefinitionVersion::new(1).unwrap(),
            ),
        );
        StoredPropertyChange::new(
            id,
            observation,
            target,
            event_at,
            ResolutionContext::new(event_at, UnixTimeMillis::new(150)),
        )
        .unwrap()
    }
}

#[test]
fn each_immutable_identity_field_can_break_an_event_time_tie() {
    let base = BASE.stored();
    for (field, winner) in [
        (
            "message ID",
            Change {
                message: "message-9",
                ..BASE
            },
        ),
        (
            "package ID",
            Change {
                package: "vendor.package-9",
                ..BASE
            },
        ),
        (
            "package version",
            Change {
                package_version: "9",
                ..BASE
            },
        ),
        ("output index", Change { output: 10, ..BASE }),
        (
            "binding ID",
            Change {
                binding: "binding-9",
                ..BASE
            },
        ),
        (
            "binding revision",
            Change {
                revision: 10,
                ..BASE
            },
        ),
        (
            "time basis",
            Change {
                basis: EventTimeBasis::ReceivedAt,
                ..BASE
            },
        ),
    ] {
        let winner = winner.stored();
        assert_eq!(
            compare_precedence(&winner, &base),
            Ordering::Greater,
            "{field}"
        );
        assert_eq!(
            compare_precedence(&base, &winner),
            Ordering::Less,
            "{field}"
        );
    }
}

#[test]
fn package_id_precedes_version_which_precedes_output_index() {
    let higher_package = Change {
        package: "vendor.package-9",
        ..BASE
    }
    .stored();
    let higher_version = Change {
        package_version: "9",
        ..BASE
    }
    .stored();
    let higher_output = Change { output: 10, ..BASE }.stored();

    assert_eq!(
        compare_precedence(&higher_package, &higher_version),
        Ordering::Greater
    );
    assert_eq!(
        compare_precedence(&higher_version, &higher_output),
        Ordering::Greater
    );
}

#[test]
fn later_event_wins_even_with_an_earlier_receipt_and_lower_identity() {
    let older = Change {
        message: "message-9",
        received_at: 3000,
        ..BASE
    }
    .stored();
    let newer = Change {
        event_at: 2000,
        received_at: 2000,
        ..BASE
    }
    .stored();

    assert_eq!(compare_precedence(&newer, &older), Ordering::Greater);
}

#[test]
fn independently_reconstructed_replay_has_equal_precedence() {
    assert_eq!(
        compare_precedence(&BASE.stored(), &BASE.stored()),
        Ordering::Equal,
    );
}
