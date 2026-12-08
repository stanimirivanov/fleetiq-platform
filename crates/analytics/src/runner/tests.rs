use super::*;
use crate::{
    CalculatorEvaluationId, CalculatorEvidenceId, CalculatorId, CalculatorInput, CalculatorRef,
    CalculatorVersion,
};
use CalculatorImplementation::{WindowMadV1, WindowMeanV1};
use fleetiq_domain::{
    DefinitionName, DefinitionVersion, PropertyDefinitionId, PropertyDefinitionRef,
    PropertyValueKind, TenantId,
};
fn prepared(
    values: &[Option<&str>],
    minimum: u16,
    implementation: CalculatorImplementation,
) -> PreparedCalculatorEvaluation {
    let time = UnixTimeMillis::new;
    let window = CalculatorWindow::new(time(0), time(100), time(100)).unwrap();
    let request = CalculatorRunRequest {
        evaluation: CalculatorEvaluation::new(
            CalculatorEvaluationId::new("e").unwrap(),
            TenantId::new("t").unwrap(),
            AssetId::new("a").unwrap(),
            CalculatorRef::new(
                CalculatorId::new("mean").unwrap(),
                CalculatorVersion::new("1").unwrap(),
            ),
            time(100),
            time(101),
        ),
        configuration: CalculatorConfigurationId::new("c").unwrap(),
        window,
        known_at: time(100),
        minimum_samples: minimum,
        target: AssetId::new("a").unwrap(),
    };
    PreparedCalculatorEvaluation::new(
        request,
        implementation,
        PropertyDefinition::new(
            PropertyDefinitionRef::new(
                PropertyDefinitionId::new("mean").unwrap(),
                DefinitionVersion::new(1).unwrap(),
            ),
            DefinitionName::new("Mean").unwrap(),
            PropertyValueKind::Decimal,
            None,
        )
        .unwrap(),
        values
            .iter()
            .enumerate()
            .map(|(i, value)| {
                (
                    CalculatorInput::new(
                        CalculatorEvidenceId::new(format!("fact-{i}")).unwrap(),
                        time(i64::try_from(i).unwrap()),
                    ),
                    value.map(|value| PropertyValue::Decimal(value.parse().unwrap())),
                )
            })
            .collect(),
    )
    .unwrap()
}
#[test]
fn mean_is_exact_until_explicit_signed_truncation() {
    for (input, expected) in [
        (vec!["1", "2"], "1.5"),
        (vec!["1", "0", "0"], "0.333333333333333333"),
        (vec!["-1", "0", "0"], "-0.333333333333333333"),
    ] {
        let input: Vec<_> = input.into_iter().map(Some).collect();
        let record = calculate_mean(prepared(&input, 1, WindowMeanV1)).unwrap();
        assert_eq!(record.outcome(), CalculatorExecutionOutcome::Complete);
        assert_eq!(
            record.outputs()[0].property().value(),
            &PropertyValue::Decimal(expected.parse().unwrap())
        );
        assert_eq!(record.outputs()[0].id().output_index(), 0);
    }
}
#[test]
fn missing_unusable_and_resource_limited_inputs_never_become_healthy_values() {
    for selection in [
        prepared(&[], 1, WindowMeanV1),
        prepared(&[Some("1")], 2, WindowMeanV1),
    ] {
        let record = calculate_mean(selection).unwrap();
        assert_eq!(
            record.outcome(),
            CalculatorExecutionOutcome::InsufficientEvidence
        );
        assert_eq!(record.outputs(), []);
    }
    let unusable = prepared(&[None], 1, WindowMeanV1);
    assert_eq!(unusable.manifest().inputs().len(), 1);
    assert_eq!(unusable.samples(), [None]);
    assert_eq!(
        calculate_mean(unusable).unwrap().outcome(),
        CalculatorExecutionOutcome::InsufficientEvidence
    );
    assert_eq!(
        calculate_mean(prepared(&[Some("1e1000")], 1, WindowMeanV1))
            .unwrap()
            .outcome(),
        CalculatorExecutionOutcome::Failed(CalculatorExecutionFailure::ResourceLimit)
    );
}

#[test]
fn mad_dispatch_retains_evidence_and_never_runs_as_a_mean() {
    let input = prepared(&["9", "10", "11", "17"].map(Some), 4, WindowMadV1);
    assert_eq!(
        calculate_mean(input.clone()),
        Err(CalculatorRunError::Context)
    );
    let record = calculate_prepared(input.clone()).unwrap();
    assert_eq!(record.outcome(), CalculatorExecutionOutcome::Complete);
    assert_eq!(record.key().manifest(), input.manifest());
    assert_eq!(
        record.outputs()[0].property().value(),
        &PropertyValue::Decimal(1.into())
    );
    assert_eq!(calculate_prepared(input).unwrap(), record);
    let unusable = prepared(&[None, Some("10"), Some("11"), Some("17")], 4, WindowMadV1);
    let insufficient = calculate_prepared(unusable).unwrap();
    assert_eq!(
        insufficient.outcome(),
        CalculatorExecutionOutcome::InsufficientEvidence
    );
    assert_eq!(insufficient.outputs(), []);
}
