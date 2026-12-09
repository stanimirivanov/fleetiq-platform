//! Public preparation and one-shot execution contracts.
#![cfg(test)]

use std::{
    convert::Infallible,
    future::{Future, ready},
    sync::Mutex,
    task::{Context, Poll, Waker},
};

use fleetiq_analytics::{
    CalculatorConfigurationId, CalculatorEvaluation, CalculatorEvaluationId,
    CalculatorEvaluationRecord, CalculatorEvaluationStore, CalculatorEvidenceId, CalculatorId,
    CalculatorImplementation, CalculatorInput, CalculatorPreparation, CalculatorRef,
    CalculatorRunError, CalculatorRunRequest, CalculatorVersion, CalculatorWindow,
    EvaluationAppendOutcome, ExecutionContractError, MAX_CALCULATOR_INPUTS,
    PreparedCalculatorEvaluation, calculate_prepared, run_calculator_once,
};
use fleetiq_domain::{
    AssetId, DefinitionName, DefinitionVersion, PropertyDefinition, PropertyDefinitionId,
    PropertyDefinitionRef, PropertyValue, PropertyValueKind, TenantId, UnixTimeMillis,
};

fn request(id: &str, evaluated_at: i64) -> CalculatorRunRequest {
    let time = UnixTimeMillis::new;
    CalculatorRunRequest {
        evaluation: CalculatorEvaluation::new(
            CalculatorEvaluationId::new(id).unwrap(),
            TenantId::new("tenant-a").unwrap(),
            AssetId::new("scope-a").unwrap(),
            CalculatorRef::new(
                CalculatorId::new("mad").unwrap(),
                CalculatorVersion::new("1").unwrap(),
            ),
            time(10),
            time(evaluated_at),
        ),
        configuration: CalculatorConfigurationId::new("config-a").unwrap(),
        window: CalculatorWindow::new(time(0), time(10), time(10)).unwrap(),
        known_at: time(10),
        minimum_samples: 4,
        target: AssetId::new("target-a").unwrap(),
    }
}

fn output() -> PropertyDefinition {
    PropertyDefinition::new(
        PropertyDefinitionRef::new(
            PropertyDefinitionId::new("flag").unwrap(),
            DefinitionVersion::new(1).unwrap(),
        ),
        DefinitionName::new("Anomaly flag").unwrap(),
        PropertyValueKind::Decimal,
        None,
    )
    .unwrap()
}

fn mad_preparation(
    request: CalculatorRunRequest,
    pairs: Vec<(CalculatorInput, Option<PropertyValue>)>,
) -> PreparedCalculatorEvaluation {
    PreparedCalculatorEvaluation::new(
        request,
        CalculatorImplementation::WindowMadV1,
        output(),
        pairs,
    )
    .unwrap()
}

fn sample(id: &str, time: i64, value: i64) -> (CalculatorInput, Option<PropertyValue>) {
    (
        CalculatorInput::new(
            CalculatorEvidenceId::new(id).unwrap(),
            UnixTimeMillis::new(time),
        ),
        Some(PropertyValue::Integer(value)),
    )
}

struct SavedPreparation(PreparedCalculatorEvaluation);

impl CalculatorPreparation for SavedPreparation {
    type Error = Infallible;

    fn prepare(
        &self,
        _: &CalculatorRunRequest,
    ) -> impl Future<Output = Result<PreparedCalculatorEvaluation, Self::Error>> + Send {
        ready(Ok(self.0.clone()))
    }
}

#[derive(Default)]
struct RecordingStore(Mutex<Vec<CalculatorEvaluationRecord>>);

impl CalculatorEvaluationStore for RecordingStore {
    type Error = Infallible;

    fn append(
        &self,
        record: &CalculatorEvaluationRecord,
    ) -> impl Future<Output = Result<EvaluationAppendOutcome, Self::Error>> + Send {
        let mut records = self.0.lock().unwrap();
        let outcome = if records.contains(record) {
            EvaluationAppendOutcome::AlreadyPresent
        } else {
            records.push(record.clone());
            EvaluationAppendOutcome::Appended
        };
        ready(Ok(outcome))
    }
}

fn run<F: Future>(future: F) -> F::Output {
    match std::pin::pin!(future)
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(result) => result,
        Poll::Pending => panic!("test adapters resolve immediately"),
    }
}

#[test]
fn a_substituted_request_never_reaches_the_store() {
    let original = request("evaluation-a", 11);
    let substitutions = [
        request("evaluation-b", 11),
        request("evaluation-a", 12),
        CalculatorRunRequest {
            configuration: CalculatorConfigurationId::new("config-b").unwrap(),
            ..original.clone()
        },
        CalculatorRunRequest {
            window: CalculatorWindow::new(
                UnixTimeMillis::new(1),
                original.window.end(),
                original.window.finalize_at(),
            )
            .unwrap(),
            ..original.clone()
        },
        CalculatorRunRequest {
            known_at: UnixTimeMillis::new(11),
            ..original.clone()
        },
        CalculatorRunRequest {
            minimum_samples: 3,
            ..original.clone()
        },
        CalculatorRunRequest {
            target: AssetId::new("target-b").unwrap(),
            ..original.clone()
        },
    ];
    let store = RecordingStore::default();
    for substituted in substitutions {
        let preparation = SavedPreparation(mad_preparation(substituted, vec![]));
        assert_eq!(
            run(run_calculator_once(&preparation, &store, &original)),
            Err(CalculatorRunError::Preparation)
        );
        assert!(store.0.lock().unwrap().is_empty());
    }
}

#[test]
fn prepared_samples_use_event_time_then_evidence_id_order() {
    let prepared = mad_preparation(
        request("evaluation-a", 11),
        vec![
            sample("fact-z", 9, 17),
            sample("fact-b", 2, 10),
            sample("fact-a", 9, 11),
            sample("fact-c", 1, 9),
        ],
    );
    let record = calculate_prepared(prepared.clone()).unwrap();
    assert_eq!(
        record.outputs()[0].property().value(),
        &PropertyValue::Decimal(1.into())
    );
    assert_eq!(record.key().manifest(), prepared.manifest());
    assert_eq!(
        prepared
            .manifest()
            .inputs()
            .iter()
            .map(|input| input.id().as_str())
            .collect::<Vec<_>>(),
        ["fact-c", "fact-b", "fact-a", "fact-z"]
    );
    assert_eq!(
        prepared.samples(),
        [9, 10, 11, 17].map(|value| Some(PropertyValue::Integer(value)))
    );
}

#[test]
fn identical_request_replays_the_same_terminal_record() {
    let request = request("evaluation-a", 11);
    let mut pairs = vec![
        sample("fact-c", 1, 9),
        sample("fact-b", 2, 10),
        sample("fact-a", 9, 11),
        sample("fact-z", 9, 17),
    ];
    let initial = SavedPreparation(mad_preparation(request.clone(), pairs.clone()));
    pairs.reverse();
    let recovered = SavedPreparation(mad_preparation(request.clone(), pairs));
    let store = RecordingStore::default();

    assert_eq!(
        run(run_calculator_once(&initial, &store, &request)),
        Ok(EvaluationAppendOutcome::Appended)
    );
    assert_eq!(
        run(run_calculator_once(&recovered, &store, &request)),
        Ok(EvaluationAppendOutcome::AlreadyPresent)
    );
    assert_eq!(store.0.lock().unwrap().len(), 1);
}

#[test]
fn preparation_rejects_invalid_selections() {
    let request = request("evaluation-a", 11);
    let oversized = (0..=MAX_CALCULATOR_INPUTS)
        .map(|index| sample(&format!("fact-{index}"), 1, 9))
        .collect();
    for (request, pairs, error) in [
        (
            CalculatorRunRequest {
                known_at: UnixTimeMillis::new(9),
                ..request.clone()
            },
            vec![],
            ExecutionContractError::PrematureSnapshot,
        ),
        (
            request.clone(),
            oversized,
            ExecutionContractError::TooManyInputs,
        ),
        (
            request.clone(),
            vec![sample("fact-a", 10, 9)],
            ExecutionContractError::OutsideWindow,
        ),
        (
            request,
            vec![sample("fact-a", 1, 9), sample("fact-a", 2, 10)],
            ExecutionContractError::DuplicateEvidence,
        ),
    ] {
        assert_eq!(
            PreparedCalculatorEvaluation::new(
                request,
                CalculatorImplementation::WindowMadV1,
                output(),
                pairs
            )
            .unwrap_err(),
            error
        );
    }
}
