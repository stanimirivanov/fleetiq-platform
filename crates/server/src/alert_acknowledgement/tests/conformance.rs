//! A bounded contract model replayed against the composed API and PostgreSQL workers.
use super::{TOKEN, authenticated, command, send, setup};
use crate::{
    alerts::tests::{boundary, get_at, rule_for_tenant, seed_calculator_topology},
    mutation_guard::MutationGuard,
};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use fleetiq_analytics::{
    CalculatedProperty, CalculatorConfigurationId, CalculatorEvaluation, CalculatorEvaluationId,
    CalculatorEvaluationRecord, CalculatorExecutionKey, CalculatorExecutionOutcome, CalculatorId,
    CalculatorInputManifest, CalculatorRef, CalculatorRunRequest, CalculatorSchedule,
    CalculatorVersion, CalculatorWindow, CalculatorWorkLease, assemble_outputs,
};
use fleetiq_domain::{
    AssetId, DefinitionName, DefinitionVersion, PropertyDefinition, PropertyDefinitionId,
    PropertyDefinitionRef, PropertyValue, PropertyValueKind, TenantId, UnitId, UnixTimeMillis,
};
use fleetiq_postgres::{PostgresAlertLifecycle, PostgresCalculatorWork};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Tenant {
    A,
    B,
}

impl Tenant {
    const ALL: [Self; 2] = [Self::A, Self::B];

    fn index(self) -> usize {
        match self {
            Self::A => 0,
            Self::B => 1,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::A => "tenant-a",
            Self::B => "tenant-b",
        }
    }

    fn alerts(self) -> String {
        format!("/api/v1/tenants/{}/alerts", self.id())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Actor {
    A,
    B,
}

impl Actor {
    fn index(self) -> usize {
        match self {
            Self::A => 0,
            Self::B => 1,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::A => "operator-a",
            Self::B => "operator-b",
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Evidence {
    Above,
    Below,
}

// Each version in the pilot has a fixed phase.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PhaseVersion {
    Pending,
    Firing,
    Resolved,
}

impl PhaseVersion {
    fn index(self) -> usize {
        match self {
            Self::Pending => 0,
            Self::Firing => 1,
            Self::Resolved => 2,
        }
    }

    fn number(self) -> usize {
        self.index() + 1
    }

    fn name(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Firing => "firing",
            Self::Resolved => "resolved",
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Submit(Tenant, Evidence),
    Ack(Tenant, Actor, PhaseVersion),
    Read(Tenant),
    Revoke(Tenant, Actor),
}

struct Transition {
    version: PhaseVersion,
    receipt: Option<(Actor, Value)>,
}

struct RuleModel {
    grants: [bool; 2],
    history: Vec<Transition>,
}

enum Decision<'a> {
    FirstReceipt,
    Retry(&'a Value),
    Conflict,
    Forbidden,
}

impl RuleModel {
    fn evidence(&mut self, evidence: Evidence) {
        // The fixed windows in the pilot each produce one of these three transitions.
        let version = match (self.history.last().map(|t| t.version), evidence) {
            (None, Evidence::Above) => PhaseVersion::Pending,
            (Some(PhaseVersion::Pending), Evidence::Above) => PhaseVersion::Firing,
            (Some(PhaseVersion::Firing), Evidence::Below) => PhaseVersion::Resolved,
            _ => panic!("evidence is outside the pilot's lifecycle"),
        };
        self.history.push(Transition {
            version,
            receipt: None,
        });
    }

    fn acknowledge(&self, actor: Actor, version: PhaseVersion) -> Decision<'_> {
        if !self.grants[actor.index()] {
            return Decision::Forbidden;
        }
        match self.history.get(version.index()) {
            Some(Transition {
                receipt: Some((author, receipt)),
                ..
            }) if *author == actor => Decision::Retry(receipt),
            Some(Transition {
                version: PhaseVersion::Pending | PhaseVersion::Firing,
                receipt: None,
            }) if version.number() == self.history.len() => Decision::FirstReceipt,
            _ => Decision::Conflict,
        }
    }
}

const DETAIL: &str = "/high/revisions/1";

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn pending_receipt_stays_in_history_as_firing_gets_its_own_receipt(pool: PgPool) {
    use {
        Action::*, Actor::A as First, Actor::B as Second, Evidence::*, PhaseVersion::*, Tenant::A,
    };
    replay(
        &pool,
        &[
            Submit(A, Above),
            Ack(A, First, Pending),
            Submit(A, Above),
            Read(A),
            Ack(A, First, Pending),
            Ack(A, Second, Pending),
            Ack(A, First, Firing),
            Read(A),
            Submit(A, Below),
            Ack(A, First, Firing),
            Ack(A, Second, Resolved),
            Revoke(A, First),
            Ack(A, First, Pending),
        ],
    )
    .await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn equal_rule_keys_are_isolated_across_tenants(pool: PgPool) {
    use {
        Action::*, Actor::A as First, Actor::B as Second, Evidence::Above, PhaseVersion::*,
        Tenant::*,
    };
    replay(
        &pool,
        &[
            Ack(A, Second, Pending),
            Submit(A, Above),
            Submit(B, Above),
            Ack(A, First, Pending),
            Read(B),
            Ack(B, First, Pending),
            Ack(B, Second, Pending),
            Ack(A, Second, Pending),
            Revoke(A, Second),
            Ack(A, Second, Pending),
            Ack(B, Second, Pending),
            Submit(B, Above),
            Ack(B, Second, Firing),
        ],
    )
    .await;
}

async fn replay(pool: &PgPool, trace: &[Action]) {
    let apps = fixture(pool).await;
    let reader = &apps[Actor::A.index()];
    let base = boundary(pool).await;
    let mut models = [
        RuleModel {
            grants: [true, true],
            history: vec![],
        },
        RuleModel {
            grants: [false, true],
            history: vec![],
        },
    ];
    let mut prior = [
        conditions(pool, Tenant::A).await,
        conditions(pool, Tenant::B).await,
    ];
    for (index, action) in trace.iter().copied().enumerate() {
        let step = format!("step {}: {action:?}", index + 1);
        match action {
            Action::Submit(tenant, evidence) => {
                let model = &mut models[tenant.index()];
                let start = base + 1000 * i64::try_from(model.history.len()).unwrap();
                let id = format!("window-{}", model.history.len() + 1);
                publish(pool, tenant, &id, start, evidence).await;
                model.evidence(evidence);
            }
            Action::Ack(tenant, actor, version) => {
                let model = &mut models[tenant.index()];
                let version_text = version.number().to_string();
                let (status, body) = send(
                    &apps[actor.index()],
                    &format!("{}{DETAIL}/acknowledgement", tenant.alerts()),
                    command(&version_text),
                )
                .await;
                match model.acknowledge(actor, version) {
                    Decision::FirstReceipt => {
                        assert_eq!(status, StatusCode::OK, "{step}: {body}");
                        let time = stored_receipt_time(pool, tenant, version).await;
                        let receipt = json!({
                            "version": version_text,
                            "actor_id": actor.id(),
                            "recorded_at_ms": time.to_string(),
                        });
                        assert_eq!(body, receipt, "{step}: first receipt");
                        model.history[version.index()].receipt = Some((actor, receipt));
                    }
                    Decision::Retry(receipt) => {
                        assert_eq!(status, StatusCode::OK, "{step}: {body}");
                        assert_eq!(&body, receipt, "{step}: original receipt");
                    }
                    Decision::Conflict => {
                        assert_eq!(status, StatusCode::CONFLICT, "{step}: {body}");
                    }
                    Decision::Forbidden => {
                        assert_eq!(status, StatusCode::FORBIDDEN, "{step}: {body}");
                    }
                }
            }
            Action::Read(tenant) => {
                observe(reader, tenant, &models[tenant.index()], &step).await;
            }
            Action::Revoke(tenant, actor) => {
                revoke(reader, tenant, actor, &step).await;
                models[tenant.index()].grants[actor.index()] = false;
            }
        }
        for tenant in Tenant::ALL {
            let slot = tenant.index();
            let after = conditions(pool, tenant).await;
            if !matches!(action, Action::Submit(target, _) if target == tenant) {
                assert_eq!(
                    after,
                    prior[slot],
                    "{step}: {} phase and intents",
                    tenant.id()
                );
            }
            let model = &models[slot];
            assert_eq!(after["transitions"], model.history.len(), "{step}");
            let intent_versions: Vec<usize> = model
                .history
                .iter()
                .filter_map(|t| {
                    matches!(t.version, PhaseVersion::Firing | PhaseVersion::Resolved)
                        .then_some(t.version.number())
                })
                .collect();
            assert_eq!(after["intents"], json!(intent_versions), "{step}");
            if !matches!(action, Action::Read(target) if target == tenant) {
                observe(reader, tenant, model, &step).await;
            }
            prior[slot] = after;
        }
    }
}

async fn observe(app: &Router, tenant: Tenant, model: &RuleModel, step: &str) {
    let root = tenant.alerts();
    let (detail_status, detail) = get_at(app, &root, DETAIL).await;
    let (history_status, history) = get_at(app, &root, &format!("{DETAIL}/transitions")).await;
    let filter = model
        .history
        .last()
        .map_or_else(String::new, |t| format!("?phase={}", t.version.name()));
    let (queue_status, queue) = get_at(app, &root, &filter).await;
    let context = format!("{step}: {}", tenant.id());
    assert_eq!(queue_status, StatusCode::OK, "{context}: {queue}");
    let Some(current) = model.history.last() else {
        assert_eq!(detail_status, StatusCode::NOT_FOUND, "{context}: {detail}");
        assert_eq!(
            history_status,
            StatusCode::NOT_FOUND,
            "{context}: {history}"
        );
        assert_eq!(queue["alerts"], json!([]), "{context}");
        return;
    };
    assert_eq!(detail_status, StatusCode::OK, "{context}: {detail}");
    assert_eq!(history_status, StatusCode::OK, "{context}: {history}");
    assert_eq!(queue["alerts"].as_array().unwrap().len(), 1, "{context}");
    let transitions = history["transitions"].as_array().unwrap();
    let version = current.version.number().to_string();
    assert_eq!(transitions.len(), model.history.len(), "{context}");
    for summary in [&detail["alert"], &queue["alerts"][0]] {
        assert_eq!(summary["version"], version, "{context}");
        assert_eq!(summary["phase"], current.version.name(), "{context}");
        assert_eq!(
            summary["latest_transition"],
            transitions[transitions.len() - 1],
            "{context}: current transition"
        );
    }
    for (actual, expected) in transitions.iter().zip(&model.history) {
        let version = expected.version.number().to_string();
        let receipt = expected
            .receipt
            .as_ref()
            .map_or(&Value::Null, |(_, value)| value);
        assert_eq!(actual["version"], version, "{context}");
        assert_eq!(actual["phase"], expected.version.name(), "{context}");
        assert_eq!(
            &actual["acknowledgement"], receipt,
            "{context}: receipt for version {version}"
        );
    }
}

async fn stored_receipt_time(pool: &PgPool, tenant: Tenant, version: PhaseVersion) -> i64 {
    sqlx::query_scalar!(
        r#"
        SELECT floor(extract(epoch FROM recorded_at) * 1000)::bigint AS "recorded_at_ms!"
        FROM analytics.alert_acknowledgements
        WHERE tenant_id = $1
            AND rule_id = 'high'
            AND revision = 1
            AND version = $2
        "#,
        tenant.id(),
        i64::try_from(version.number()).unwrap()
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn conditions(pool: &PgPool, tenant: Tenant) -> Value {
    sqlx::query_scalar!(
        r#"
        SELECT jsonb_build_object('condition', to_jsonb (lifecycle), 'transitions', (
                    SELECT count(*)
                    FROM analytics.alert_transitions
                    WHERE tenant_id = $1
                        AND rule_id = 'high'
                        AND revision = 1), 'intents', COALESCE((
                        SELECT jsonb_agg(transition_version ORDER BY transition_version)
                        FROM analytics.alert_notification_intents
                        WHERE tenant_id = $1
                            AND rule_id = 'high'
                            AND revision = 1), '[]'::jsonb)) AS "snapshot!"
        FROM analytics.alert_lifecycles lifecycle
        WHERE tenant_id = $1
            AND rule_id = 'high'
            AND revision = 1
        "#,
        tenant.id()
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[expect(
    clippy::too_many_lines,
    reason = "Keep the setup SQL beside the assertions that exercise the fixture."
)]
async fn fixture(pool: &PgPool) -> [Router; 2] {
    let a = setup(pool).await;
    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO identity.actors (
            actor_id)
        VALUES (
            'operator-b');

        INSERT INTO identity.external_actor_identities
        VALUES (
            'workload',
            'second',
            'operator-b');

        INSERT INTO identity.tenant_action_grants
        VALUES
            (
                'tenant-a',
                'operator-a',
                'alerts.acknowledge'),
            (
                'tenant-a',
                'operator-a',
                'access.manage'),
            (
                'tenant-a',
                'operator-b',
                'alerts.acknowledge'),
            (
                'tenant-b',
                'operator-b',
                'alerts.acknowledge'),
            (
                'tenant-b',
                'operator-a',
                'alerts.manage');

        INSERT INTO metadata.property_definitions (
            tenant_id,
            property_id,
            version,
            display_name,
            value_kind,
            canonical_unit)
        VALUES (
            'tenant-b',
            'electrical.voltage',
            1,
            'Voltage',
            'integer',
            'volt');

        INSERT INTO metadata.asset_type_definitions (
            tenant_id,
            type_id,
            version,
            display_name,
            property_count)
        VALUES (
            'tenant-b',
            'equipment',
            1,
            'Equipment',
            1);

        INSERT INTO metadata.asset_type_properties (
            tenant_id,
            type_id,
            type_version,
            property_id,
            property_version,
            property_ordinal)
        VALUES (
            'tenant-b',
            'equipment',
            1,
            'electrical.voltage',
            1,
            1);

        INSERT INTO metadata.assets (
            tenant_id,
            asset_id,
            type_id,
            type_version,
            display_name)
        VALUES (
            'tenant-b',
            'asset-a',
            'equipment',
            1,
            'Asset A');
        " })
    .execute(pool)
    .await
    .unwrap();
    seed_calculator_topology(pool, Tenant::B.id()).await;
    for tenant in Tenant::ALL {
        rule_for_tenant(pool, tenant.id(), "high", "0", 1000).await;
    }
    let b = crate::protected_application_router(
        pool.clone(),
        authenticated(pool, "second"),
        MutationGuard::Workload,
    );
    [a, b]
}

async fn revoke(app: &Router, tenant: Tenant, actor: Actor, step: &str) {
    let request = Request::post(format!(
        "/api/v1/tenants/{}/actors/{}/access-changes",
        tenant.id(),
        actor.id()
    ))
    .header("authorization", format!("Bearer {TOKEN}"))
    .header("content-type", "application/json")
    .body(Body::from(
        json!({
            "change_id": "pilot-revoke",
            "kind": "revoke",
            "action": "alerts.acknowledge",
        })
        .to_string(),
    ))
    .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{step}: {}",
        String::from_utf8_lossy(&body)
    );
}

#[expect(
    clippy::too_many_lines,
    reason = "Keep the setup SQL beside the assertions that exercise the fixture."
)]
async fn publish(pool: &PgPool, tenant: Tenant, id: &str, start: i64, evidence: Evidence) {
    let work = PostgresCalculatorWork::new(pool.clone());
    let tenant = TenantId::new(tenant.id()).unwrap();
    let calculator = CalculatorRef::new(
        CalculatorId::new("mean").unwrap(),
        CalculatorVersion::new("1").unwrap(),
    );
    let configuration = CalculatorConfigurationId::new(id).unwrap();
    let scope = AssetId::new("asset-a").unwrap();
    let target = AssetId::new("result").unwrap();
    let end = UnixTimeMillis::new(start + 1000);
    let window = CalculatorWindow::new(UnixTimeMillis::new(start), end, end).unwrap();
    let evaluation = CalculatorEvaluation::new(
        CalculatorEvaluationId::new(id).unwrap(),
        tenant.clone(),
        scope.clone(),
        calculator.clone(),
        end,
        end,
    );
    let key = CalculatorExecutionKey::new(
        tenant.clone(),
        scope.clone(),
        calculator.clone(),
        configuration.clone(),
        CalculatorInputManifest::new(window, end, vec![]).unwrap(),
    );
    let outputs =
        assemble_outputs(&evaluation, [calculator_output(target.clone(), evidence)]).unwrap();
    let record = CalculatorEvaluationRecord::new(
        key,
        evaluation.clone(),
        CalculatorExecutionOutcome::Complete,
        outputs,
        1,
    )
    .unwrap();
    work.register(&CalculatorSchedule {
        tenant: tenant.clone(),
        id: configuration.clone(),
        calculator,
        configuration: configuration.clone(),
        scope,
        target: target.clone(),
        first_start: window.start(),
        window_ms: 1000,
        lateness_ms: 0,
        minimum_samples: 1,
    })
    .await
    .unwrap();
    // The test supplies an already issued lease to keep the window deterministic.
    // Completion still publishes the evaluation and marks the work done atomically.
    sqlx::query!(
        r"
        INSERT INTO analytics.calculator_work (
            tenant_id,
            evaluation_id,
            schedule_id,
            start_ms,
            request,
            generation,
            lease_until_ms)
        VALUES (
            $1,
            $2,
            $2,
            $3,
            $4,
            1,
            9223372036854775807)
        ",
        tenant.as_str(),
        id,
        start,
        json!({
            "scope": "asset-a", "calculator": "mean", "version": "1", "configuration": id,
            "start": start, "end": end.get(), "finalize": end.get(), "known": end.get(),
            "evaluated": end.get(), "minimum": 1, "target": "result",
        })
    )
    .execute(pool)
    .await
    .unwrap();
    work.complete(
        &CalculatorWorkLease {
            request: CalculatorRunRequest {
                evaluation,
                configuration,
                window,
                known_at: end,
                minimum_samples: 1,
                target,
            },
            generation: 1,
        },
        &record,
    )
    .await
    .unwrap();
    let lifecycle = PostgresAlertLifecycle::new(pool.clone());
    assert!(lifecycle.advance_one().await.unwrap());
    assert!(!lifecycle.advance_one().await.unwrap());
}

fn calculator_output(target: AssetId, evidence: Evidence) -> CalculatedProperty {
    let unit = UnitId::new("volt").unwrap();
    let property = PropertyDefinition::new(
        PropertyDefinitionRef::new(
            PropertyDefinitionId::new("mean.voltage").unwrap(),
            DefinitionVersion::new(1).unwrap(),
        ),
        DefinitionName::new("Mean").unwrap(),
        PropertyValueKind::Decimal,
        Some(unit.clone()),
    )
    .unwrap();
    let value = match evidence {
        Evidence::Above => "1",
        Evidence::Below => "0",
    };
    CalculatedProperty::new(
        target,
        &property,
        PropertyValue::Decimal(value.parse().unwrap()),
        Some(unit),
    )
    .unwrap()
}
