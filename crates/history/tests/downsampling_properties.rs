//! Numeric evidence through the public fixed-bucket reducer (ADR 0149).
#![cfg(test)]

#[path = "../../domain/tests/property_support/mod.rs"]
mod property_support;

use bigdecimal::BigDecimal;
use fleetiq_domain::{PropertyValue, PropertyValueKind};
use fleetiq_history::downsampling::{NumericSample, NumericSpec, SummaryFailure, summarize};
use fleetiq_telemetry::ObservationQuality::{self, Good, Invalid, Uncertain};
use hegel::{TestCase, generators as gs};
use property_support::settings;

#[derive(Clone, Copy, Debug)]
struct Evidence {
    bucket: i64,
    offset: i64,
    coefficient: i64,
    scale: u32,
    quality: ObservationQuality,
}

impl Evidence {
    fn sample(self, id: usize, width: i64, kind: PropertyValueKind) -> NumericSample {
        NumericSample {
            identity: id.to_string(),
            event_at_ms: self.bucket * width + self.offset,
            value: if kind == PropertyValueKind::Integer {
                PropertyValue::Integer(self.coefficient)
            } else {
                PropertyValue::Decimal(BigDecimal::new(self.coefficient.into(), self.scale.into()))
            },
            unit: None,
            quality: self.quality,
        }
    }

    // At most 100 signed 64-bit coefficients times 10^6 fit in i128.
    fn millionths(self) -> i128 {
        i128::from(self.coefficient) * 10_i128.pow(6 - self.scale)
    }
}

fn decimal(millionths: i128) -> BigDecimal {
    BigDecimal::new(millionths.into(), 6)
}

fn check_buckets(
    first: i64,
    width: i64,
    kind: PropertyValueKind,
    assigned: &[Evidence],
    arrivals: &[usize],
) {
    let spec = NumericSpec::new(first * width, (first + 6) * width, width).unwrap();
    let rows = arrivals
        .iter()
        .map(|&id| assigned[id].sample(id, width, kind))
        .collect::<Vec<_>>();
    let buckets = summarize(spec, kind, None, &rows).unwrap();
    assert_eq!(buckets.len(), 6);
    for (number, actual) in (first..first + 6).zip(buckets) {
        let members = assigned.iter().filter(|row| row.bucket == number);
        let total = members.clone().count();
        let good = members
            .filter(|row| row.quality == Good)
            .map(|row| row.millionths())
            .collect::<Vec<_>>();
        assert_eq!(
            (actual.start, actual.end),
            (number * width, (number + 1) * width)
        );
        assert_eq!(actual.total as usize, total);
        assert_eq!(actual.count as usize, good.len());
        assert_eq!(actual.excluded as usize, total - good.len());
        assert_eq!(actual.minimum, good.iter().copied().min().map(decimal));
        assert_eq!(actual.maximum, good.iter().copied().max().map(decimal));
        assert_eq!(actual.sum, decimal(good.iter().sum()));
    }
}

fn kind(tc: &TestCase) -> PropertyValueKind {
    tc.draw(gs::sampled_from(vec![
        PropertyValueKind::Integer,
        PropertyValueKind::Decimal,
    ]))
}

fn evidence(
    tc: &TestCase,
    kind: PropertyValueKind,
    bucket: i64,
    offset: i64,
    quality: ObservationQuality,
) -> Evidence {
    Evidence {
        bucket,
        offset,
        quality,
        coefficient: tc.draw(gs::integers::<i64>()),
        scale: if kind == PropertyValueKind::Integer {
            0
        } else {
            tc.draw(gs::integers::<u32>().max_value(6))
        },
    }
}

/// Rounding negative times toward zero, collapsing simultaneous identities or
/// counting retries changes a bucket. Assign identities to six signed buckets,
/// including both edges, a simultaneous pair and an excluded-only bucket.
/// Some buckets may remain empty after the extra readings are assigned.
/// Compare geometry, all counts, extrema and sum before and after shuffled
/// retries with the original assignments in integer millionths. At width 10,
/// good 1.2 and -0.02 at -1 plus a retry give two contributions totaling 1.18
/// in [-10, 0). An uncertain reading at 0 contributes only to the next total
/// and excluded count.
#[hegel::test(settings())]
fn signed_buckets_preserve_exact_good_values_across_reordering_and_retries(tc: TestCase) {
    let first = tc.draw(gs::integers::<i64>().min_value(-4).max_value(-1));
    let width = tc.draw(gs::integers::<i64>().min_value(2).max_value(1000));
    let kind = kind(&tc);
    let mut assigned = vec![
        evidence(&tc, kind, first, 0, Good),
        evidence(&tc, kind, -1, width - 1, Good),
        evidence(&tc, kind, -1, width - 1, Good),
        evidence(&tc, kind, 0, 0, Uncertain),
        evidence(&tc, kind, first + 5, width - 1, Invalid),
    ];
    let extra = tc.draw(gs::integers::<usize>().max_value(10));
    for _ in 0..extra {
        let bucket = tc.draw(gs::integers::<i64>().min_value(first).max_value(first + 3));
        let offset = tc.draw(gs::integers::<i64>().min_value(0).max_value(width - 1));
        let quality = tc.draw(gs::sampled_from(vec![Good, Uncertain, Invalid]));
        assigned.push(evidence(&tc, kind, bucket, offset, quality));
    }
    let ids = (0..assigned.len()).collect::<Vec<_>>();
    let mut arrivals = tc.draw(gs::permutations(&ids));
    if arrivals == ids {
        arrivals.reverse();
    }
    arrivals.extend([1, 4]);
    tc.event(format!("kind = {kind:?}"));
    tc.event(format!("first = {first}"));
    tc.event(format!("extra = {extra}"));
    tc.note(&format!(
        "{kind:?} first={first} width={width} {assigned:?} arrivals={arrivals:?}"
    ));
    check_buckets(first, width, kind, &assigned, &ids);
    check_buckets(first, width, kind, &assigned, &arrivals);
}

/// Matching timestamps alone can hide a conflicting interpretation. Draw one
/// valid reading and change only quality or only the coefficient. Exact repeats
/// must succeed, but either ordering of each changed pair must be `InvalidEvidence`.
/// For example, identity 0 at -1 cannot report both invalid 2 and invalid 3,
/// even though neither value contributes to the sum.
#[hegel::test(settings())]
fn same_identity_and_time_reject_quality_or_value_conflicts_in_both_orders(tc: TestCase) {
    let kind = kind(&tc);
    let quality = tc.draw(gs::sampled_from(vec![Good, Uncertain, Invalid]));
    let offset = tc.draw(gs::integers::<i64>().max_value(9).min_value(0));
    let original = evidence(&tc, kind, -1, offset, quality);
    let changed_quality = Evidence {
        quality: match quality {
            Good => Uncertain,
            Uncertain => Invalid,
            Invalid => Good,
        },
        ..original
    };
    let changed_value = Evidence {
        coefficient: original.coefficient ^ 1,
        ..original
    };
    let spec = NumericSpec::new(-10, 0, 10).unwrap();
    tc.event(format!("quality = {quality:?}"));
    tc.event(format!("kind = {kind:?}"));
    tc.note(&format!("{kind:?} {original:?}"));
    let row = original.sample(0, 10, kind);
    assert!(summarize(spec, kind, None, &[row.clone(), row.clone()]).is_ok());
    for change in [changed_quality, changed_value] {
        let other = change.sample(0, 10, kind);
        for pair in [[row.clone(), other.clone()], [other, row.clone()]] {
            assert_eq!(
                summarize(spec, kind, None, &pair),
                Err(SummaryFailure::InvalidEvidence),
                "{pair:?}"
            );
        }
    }
}

/// Applying both limits to the same collection rejects legal retries or admits
/// too many rows. Draw a reading and a retry identity. Check the unique limit
/// without retries, then hold two identities fixed across the raw limit. For
/// example, 100 distinct good ones sum to 100 and 101 fail. Two good ones plus
/// 114 repeats sum to 2, while one further repeat must return `InputLimit`.
#[hegel::test(settings())]
fn unique_and_raw_limits_apply_independently_at_their_exact_boundaries(tc: TestCase) {
    let kind = kind(&tc);
    let original = evidence(&tc, kind, -1, 0, Good);
    let retry = tc.draw(gs::integers::<usize>().max_value(1));
    tc.event(format!("retry = {retry}"));
    tc.event(format!("kind = {kind:?}"));
    tc.note(&format!("{kind:?} {original:?} retry={retry}"));
    let spec = NumericSpec::new(-1, 0, 1).unwrap();
    let mut rows = (0..100)
        .map(|id| original.sample(id, 1, kind))
        .collect::<Vec<_>>();
    let check = |rows: &[NumericSample], count: u32| {
        let result = summarize(spec, kind, None, rows).unwrap();
        assert_eq!(result[0].total, count);
        assert_eq!(result[0].count, count);
        assert_eq!(
            result[0].sum,
            decimal(original.millionths() * i128::from(count))
        );
    };
    check(&rows, 100);
    rows.push(original.sample(100, 1, kind));
    assert_eq!(
        summarize(spec, kind, None, &rows),
        Err(SummaryFailure::InputLimit)
    );
    rows.truncate(2);
    rows.resize(116, original.sample(retry, 1, kind));
    check(&rows, 2);
    rows.push(original.sample(retry, 1, kind));
    assert_eq!(
        summarize(spec, kind, None, &rows),
        Err(SummaryFailure::InputLimit)
    );
}

#[test]
fn signed_window_and_encoded_identity_boundaries_reject_invalid_evidence() {
    let spec = NumericSpec::new(-10, 10, 10).unwrap();
    let reduce = |identity: String, event_at_ms| {
        summarize(
            spec,
            PropertyValueKind::Integer,
            None,
            &[NumericSample {
                identity,
                event_at_ms,
                value: PropertyValue::Integer(1),
                unit: None,
                quality: Good,
            }],
        )
    };
    let full = "🚚".repeat(2048);
    assert!(reduce(full.clone(), -10).is_ok());
    for (id, time) in [
        (String::new(), 0),
        (format!("{full}a"), 0),
        ("a".into(), -11),
        ("a".into(), 10),
    ] {
        assert_eq!(reduce(id, time), Err(SummaryFailure::InvalidEvidence));
    }
}
