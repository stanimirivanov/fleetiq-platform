use super::*;
use crate::{DefinitionVersion, RelationshipTypeId};

fn instant(value: i64) -> UnixTimeMillis {
    UnixTimeMillis::new(value)
}

fn relationship(interval: EffectiveInterval) -> AssetRelationship {
    AssetRelationship::new(
        TenantId::new("tenant-a").expect("valid tenant ID"),
        AssetRelationshipId::new("relationship-1").expect("valid relationship ID"),
        RecordedRevision::new(
            RecordRevision::new(1).expect("valid record revision"),
            instant(2_000),
        ),
        RelationshipTypeRef::new(
            RelationshipTypeId::new("physical.contains").expect("valid relationship type ID"),
            DefinitionVersion::new(1).expect("valid definition version"),
        ),
        RelationshipEndpoints::new(
            AssetId::new("assembly-a").expect("valid source asset ID"),
            AssetId::new("component-b").expect("valid target asset ID"),
        ),
        interval,
    )
}

#[test]
fn unix_time_millis_round_trips_across_the_epoch() {
    for milliseconds in [-1, 0, 1] {
        assert_eq!(UnixTimeMillis::new(milliseconds).get(), milliseconds);
    }
}

#[test]
fn revisions_start_at_one() {
    assert_eq!(RecordRevision::new(0), Err(RecordRevisionError::Zero));
    assert_eq!(
        RecordRevision::new(1).expect("valid record revision").get(),
        1
    );
}

#[test]
fn rejects_empty_and_reversed_intervals() {
    assert_eq!(
        EffectiveInterval::new(instant(10), Some(instant(10))),
        Err(EffectiveIntervalError::EndNotAfterStart)
    );
    assert_eq!(
        EffectiveInterval::new(instant(10), Some(instant(9))),
        Err(EffectiveIntervalError::EndNotAfterStart)
    );
}

#[test]
fn interval_is_inclusive_at_start_and_exclusive_at_end() {
    let interval =
        EffectiveInterval::new(instant(10), Some(instant(20))).expect("valid effective interval");

    assert_eq!(interval.end(), Some(instant(20)));
    assert!(!interval.contains(instant(9)));
    assert!(interval.contains(instant(10)));
    assert!(interval.contains(instant(19)));
    assert!(!interval.contains(instant(20)));
}

#[test]
fn open_interval_has_no_effective_end() {
    let interval =
        EffectiveInterval::new(instant(10), None).expect("valid open effective interval");

    assert_eq!(interval.start(), instant(10));
    assert_eq!(interval.end(), None);
    assert!(interval.contains(instant(i64::MAX)));
}

#[test]
fn adjacent_intervals_do_not_overlap() {
    let first =
        EffectiveInterval::new(instant(10), Some(instant(20))).expect("valid effective interval");
    let second =
        EffectiveInterval::new(instant(20), Some(instant(30))).expect("valid effective interval");
    let overlapping =
        EffectiveInterval::new(instant(19), Some(instant(30))).expect("valid effective interval");

    assert!(!first.overlaps(second));
    assert!(!second.overlaps(first));
    assert!(first.overlaps(overlapping));
}

#[test]
fn relationship_preserves_direction_type_and_bitemporal_metadata() {
    let interval = EffectiveInterval::new(instant(1_000), Some(instant(3_000)))
        .expect("valid effective interval");
    let relationship = relationship(interval);

    assert_eq!(relationship.tenant_id().as_str(), "tenant-a");
    assert_eq!(relationship.id().as_str(), "relationship-1");
    assert_eq!(relationship.revision().get(), 1);
    assert_eq!(relationship.recorded_at(), instant(2_000));
    assert_eq!(
        relationship.relationship_type().id().as_str(),
        "physical.contains"
    );
    assert_eq!(relationship.source_asset_id().as_str(), "assembly-a");
    assert_eq!(relationship.target_asset_id().as_str(), "component-b");
    assert_eq!(relationship.effective_interval(), interval);
    assert!(relationship.is_effective_at(instant(1_500)));
}

#[test]
fn open_interval_starting_at_the_last_instant_overlaps_itself() {
    let last = instant(i64::MAX);
    let interval = EffectiveInterval::new(last, None).expect("one representable instant");
    assert!(interval.contains(last));
    assert!(interval.overlaps(interval));
}
