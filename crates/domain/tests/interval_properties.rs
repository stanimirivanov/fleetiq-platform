//! Effective time is a set of representable milliseconds. Model it with a
//! wider range so the exclusive end of the entire timeline fits exactly.
#![cfg(test)]

mod property_support;

use fleetiq_domain::{
    AssetId, AssetRelationship, AssetRelationshipId, DefinitionVersion, DeviceEndpointId,
    EffectiveInterval, EffectiveIntervalError, PropertyDefinitionId, PropertyDefinitionRef,
    RecordRevision, RecordedRevision, RelationshipEndpoints, RelationshipTypeId,
    RelationshipTypeRef, SignalBinding, SignalBindingId, SignalSource, SignalTarget,
    SourceSignalId, TenantId, UnixTimeMillis,
};
use hegel::{TestCase, generators as gs};
use property_support::settings;
use std::ops::Range;

#[derive(Clone, Copy, Debug)]
struct Bounds(i64, Option<i64>);

impl Bounds {
    fn model(self) -> Range<i128> {
        i128::from(self.0)..self.1.map_or(i128::from(i64::MAX) + 1, i128::from)
    }

    fn interval(self) -> EffectiveInterval {
        let interval =
            EffectiveInterval::new(UnixTimeMillis::new(self.0), self.1.map(UnixTimeMillis::new))
                .expect("generated nonempty range");
        assert_eq!(interval.start().get(), self.0);
        assert_eq!(interval.end().map(UnixTimeMillis::get), self.1);
        interval
    }

    fn probes(self) -> impl Iterator<Item = i64> {
        let range = self.model();
        [range.start, range.end]
            .into_iter()
            .flat_map(|point| point - 1..=point + 1)
            .filter_map(|point| i64::try_from(point).ok())
    }
}

// Four strictly ordered points. Vary each gap without rejection or overflow.
fn points(tc: &TestCase) -> [i64; 4] {
    let gap = || tc.draw(gs::integers::<i64>().min_value(1).max_value(32));
    let [x, y, z] = [gap(), gap(), gap()];
    let near = |a| [a, a + x, a + x + y, a + x + y + z];
    let (region, points) = tc.draw(gs::sampled_from(vec![
        ("minimum", near(i64::MIN)),
        ("epoch", near(-x)),
        ("maximum", near(i64::MAX - x - y - z)),
        ("full span", [i64::MIN, -x, y, i64::MAX]),
    ]));
    tc.event(format!("region = {region}"));
    points
}

fn pair(tc: &TestCase) -> [Bounds; 2] {
    let [a, b, c, d] = points(tc);
    let (shape, pair) = tc.draw(gs::sampled_from(vec![
        ("open", [Bounds(a, None), Bounds(d, None)]),
        ("equal", [Bounds(a, Some(d)); 2]),
        ("contained", [Bounds(a, Some(d)), Bounds(b, Some(c))]),
        ("disjoint", [Bounds(a, Some(b)), Bounds(c, Some(d))]),
        ("adjacent", [Bounds(a, Some(b)), Bounds(b, Some(d))]),
        ("crossing", [Bounds(a, Some(c)), Bounds(b, Some(d))]),
        ("open tail", [Bounds(a, Some(d)), Bounds(d, None)]),
        ("open crossing", [Bounds(a, Some(c)), Bounds(b, None)]),
    ]));
    tc.event(format!("shape = {shape}"));
    pair
}

/// A finite sentinel for an open end loses the last instant. Draw a related
/// pair and compare both overlap directions and self-overlap with nonempty
/// widened intersections. For [0, ∞) and [MAX, ∞) the intersection has width 1.
#[hegel::test(settings())]
fn overlap_in_either_direction_requires_a_shared_millisecond(tc: TestCase) {
    let [left, right] = pair(&tc);
    let (a, b) = (left.model(), right.model());
    let width = a.end.min(b.end) - a.start.max(b.start);
    let (first, second) = (left.interval(), right.interval());
    assert!(first.overlaps(first), "{left:?}");
    assert!(second.overlaps(second), "{right:?}");
    assert_eq!(first.overlaps(second), width > 0, "{left:?} and {right:?}");
    assert_eq!(second.overlaps(first), width > 0, "{right:?} and {left:?}");
}

/// An inclusive end would let adjacent intervals claim the same instant.
/// Probe both sets of boundaries and representable neighbors against the raw
/// widened ranges. At 0, [-1, 0) excludes the instant and [0, 1) includes it.
#[hegel::test(settings())]
fn membership_includes_the_start_and_stops_before_the_end(tc: TestCase) {
    let [left, right] = pair(&tc);
    for bounds in [left, right] {
        let interval = bounds.interval();
        for at in left.probes().chain(right.probes()) {
            assert_eq!(
                interval.contains(UnixTimeMillis::new(at)),
                bounds.model().contains(&i128::from(at)),
                "{bounds:?} at {at}"
            );
        }
    }
}

/// Weak ordering could admit empty ranges, while signed subtraction could
/// misclassify distant ends. Order two generated points backwards or reuse
/// one point. Even [MAX, MIN) must return the same typed error as [0, 0).
#[hegel::test(settings())]
fn empty_and_reversed_bounds_return_end_not_after_start(tc: TestCase) {
    let points = points(&tc);
    let start = tc.draw(gs::sampled_from(&points));
    let end = tc.draw(gs::sampled_from(&points));
    let (start, end) = (start.max(end), start.min(end));
    tc.event(format!("empty = {}", start == end));
    assert_eq!(
        EffectiveInterval::new(UnixTimeMillis::new(start), Some(UnixTimeMillis::new(end))),
        Err(EffectiveIntervalError::EndNotAfterStart),
        "[{start}, {end})"
    );
}

fn relationship(interval: EffectiveInterval, revision: RecordedRevision) -> AssetRelationship {
    AssetRelationship::new(
        TenantId::new("tenant-a").unwrap(),
        AssetRelationshipId::new("relationship-1").unwrap(),
        revision,
        RelationshipTypeRef::new(
            RelationshipTypeId::new("physical.contains").unwrap(),
            DefinitionVersion::new(1).unwrap(),
        ),
        RelationshipEndpoints::new(
            AssetId::new("assembly-a").unwrap(),
            AssetId::new("component-b").unwrap(),
        ),
        interval,
    )
}

fn binding(interval: EffectiveInterval, revision: RecordedRevision) -> SignalBinding {
    SignalBinding::new(
        TenantId::new("tenant-a").unwrap(),
        SignalBindingId::new("binding-1").unwrap(),
        revision,
        SignalSource::new(
            AssetId::new("gateway-1").unwrap(),
            DeviceEndpointId::new("can-primary").unwrap(),
            SourceSignalId::new("electrical.voltage").unwrap(),
        ),
        SignalTarget::new(
            AssetId::new("power-system-1").unwrap(),
            PropertyDefinitionRef::new(
                PropertyDefinitionId::new("electrical.voltage").unwrap(),
                DefinitionVersion::new(3).unwrap(),
            ),
        ),
        interval,
    )
}

/// Applying a knowledge cutoff inside either fact would hide retroactive
/// data. Draw recorded time independently of a finite or open range. Check
/// both public lookups at boundary neighbors and at the recorded instant
/// against raw range membership. A fact for [-2, 0) recorded at 1 applies
/// at -1 and does not apply at 1.
#[hegel::test(settings())]
fn relationship_and_binding_effectivity_is_independent_of_recorded_time(tc: TestCase) {
    let [a, _, _, d] = points(&tc);
    let bounds = tc.draw(gs::sampled_from(vec![
        Bounds(a, Some(d)),
        Bounds(a, None),
        Bounds(d, None),
    ]));
    let recorded = tc.draw(gs::integers::<i64>());
    let model = bounds.model();
    let position = if recorded < bounds.0 {
        "before"
    } else if model.contains(&i128::from(recorded)) {
        "inside"
    } else {
        "after"
    };
    tc.event(format!("recorded = {position}"));
    tc.event(format!("open = {}", bounds.1.is_none()));
    let revision = RecordedRevision::new(
        RecordRevision::new(1).unwrap(),
        UnixTimeMillis::new(recorded),
    );
    let interval = bounds.interval();
    let edge = relationship(interval, revision);
    let signal = binding(interval, revision);
    assert_eq!(edge.recorded_at().get(), recorded);
    assert_eq!(signal.recorded_at().get(), recorded);
    assert_eq!(edge.effective_interval(), interval);
    assert_eq!(signal.effective_interval(), interval);
    for at in bounds.probes().chain([recorded]) {
        let expected = model.contains(&i128::from(at));
        let instant = UnixTimeMillis::new(at);
        assert_eq!(
            edge.is_effective_at(instant),
            expected,
            "relationship {bounds:?} at {at}, recorded {recorded}"
        );
        assert_eq!(
            signal.is_effective_at(instant),
            expected,
            "binding {bounds:?} at {at}, recorded {recorded}"
        );
    }
}
