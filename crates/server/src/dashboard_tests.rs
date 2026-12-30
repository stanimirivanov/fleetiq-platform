use crate::{mutation_guard::MutationGuard, protected_application_router};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

const ROOT: &str = "/api/v1/tenants/tenant-a/dashboards/traction";
const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn app(pool: &PgPool, guard: MutationGuard) -> Router {
    as_subject(pool, guard, "operator")
}
fn as_subject(pool: &PgPool, guard: MutationGuard, subject: &str) -> Router {
    let config = crate::ServerConfig::from_values("postgres://localhost/test", "127.0.0.1:0")
        .unwrap()
        .with_bearer_identity(TOKEN, "workload", subject)
        .unwrap();
    let authentication = fleetiq_access::CallerAuthenticationService::new(
        crate::bearer_authentication::ConfiguredBearerAuthenticator::new(
            config.bearer_identity().unwrap().clone(),
        ),
        fleetiq_postgres::PostgresActorIdentityResolver::new(pool.clone()),
    );
    protected_application_router(pool.clone(), authentication, guard)
}
async fn setup(pool: &PgPool) -> Router {
    sqlx::raw_sql(include_str!(
        "../../postgres/tests/property_history/topology.sql"
    ))
    .execute(pool)
    .await
    .unwrap();
    app(pool, MutationGuard::Workload)
}
async fn grant(pool: &PgPool, action: &str) {
    sqlx::query("INSERT INTO identity.tenant_action_grants VALUES ( 'tenant-a', 'operator-a', $1)")
        .bind(action)
        .execute(pool)
        .await
        .unwrap();
}
fn definition() -> Value {
    json!({"schema_version":1,"title":"Traction","panels":[{"label":"Voltage","property_id":"electrical.voltage","version":1}]})
}
async fn send(router: &Router, method: &str, suffix: &str, value: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(format!("{ROOT}{suffix}"))
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("content-type", "application/json")
        .body(Body::from(value.to_string()))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    assert_eq!(response.headers()["cache-control"], "no-store");
    let data = to_bytes(response.into_body(), 65536).await.unwrap();
    (status, serde_json::from_slice(&data).unwrap())
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn only_an_authorized_creator_can_append_revision_one(pool: PgPool) {
    let router = setup(&pool).await;
    assert_eq!(
        send(&router, "PUT", "/revisions/1", definition()).await.0,
        StatusCode::FORBIDDEN
    );
    grant(&pool, "dashboards.create").await;
    assert_eq!(
        send(&router, "PUT", "/revisions/1", definition()).await.0,
        StatusCode::OK
    );
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn ordered_revisions_preserve_the_first_receipt_and_require_read_access(pool: PgPool) {
    let router = setup(&pool).await;
    grant(&pool, "dashboards.create").await;
    assert_eq!(
        send(&router, "PUT", "/revisions/1", definition()).await.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&router, "GET", "", Value::Null).await.0,
        StatusCode::FORBIDDEN
    );
    grant(&pool, "dashboards.read").await;
    let (status, first) = send(&router, "GET", "", Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["actor_id"], "operator-a");
    assert_eq!(first["definition"], definition());
    assert_eq!(first["revision"], 1);
    assert_eq!(
        send(&router, "PUT", "/revisions/2", definition()).await.0,
        StatusCode::FORBIDDEN
    );
    grant(&pool, "dashboards.edit").await;
    assert_eq!(
        send(&router, "PUT", "/revisions/3", definition()).await.0,
        StatusCode::CONFLICT
    );
    let mut changed = definition();
    changed["title"] = json!("Revised");
    assert_eq!(
        send(&router, "PUT", "/revisions/1", changed.clone())
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        send(&router, "PUT", "/revisions/2", changed.clone())
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        send(&router, "GET", "", Value::Null).await.1["definition"],
        changed
    );
    assert_eq!(
        send(&router, "PUT", "/revisions/1", definition()).await.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&router, "GET", "/revisions/1", Value::Null).await.1,
        first
    );
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn reject_unsafe_definitions_and_missing_browser_protection(pool: PgPool) {
    let router = setup(&pool).await;
    grant(&pool, "dashboards.create").await;
    let guarded = app(
        &pool,
        MutationGuard::Browser {
            public_origin: "https://web.test".into(),
        },
    );
    assert_eq!(
        send(&guarded, "PUT", "/revisions/1", definition()).await.0,
        StatusCode::FORBIDDEN
    );
    let mut extra = definition();
    extra["panels"][0]["script"] = json!("unsupported");
    let mut bad = definition();
    bad["schema_version"] = json!(2);
    let mut large = definition();
    large["panels"] = json!(vec![definition()["panels"][0].clone(); 21]);
    for doc in [extra, bad, large, json!({})] {
        assert_eq!(
            send(&router, "PUT", "/revisions/1", doc).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    grant(&pool, "dashboards.read").await;
    assert_eq!(
        send(&router, "GET", "", Value::Null).await.0,
        StatusCode::NOT_FOUND
    );
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn one_concurrent_winner_and_no_cross_tenant_or_mutable_history(pool: PgPool) {
    let router = setup(&pool).await;
    grant(&pool, "dashboards.create").await;
    grant(&pool, "dashboards.read").await;
    let mut other = definition();
    other["title"] = json!("Alternative");
    let (a, b) = tokio::join!(
        send(&router, "PUT", "/revisions/1", definition()),
        send(&router, "PUT", "/revisions/1", other)
    );
    let mut codes = [a.0, b.0];
    codes.sort();
    assert_eq!(codes, [StatusCode::OK, StatusCode::CONFLICT]);
    let read_other = || async {
        let request = Request::get(ROOT.replace("tenant-a", "tenant-b"))
            .header("authorization", format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .unwrap();
        router.clone().oneshot(request).await.unwrap().status()
    };
    assert_eq!(read_other().await, StatusCode::FORBIDDEN);
    sqlx::query("INSERT INTO identity.tenant_action_grants VALUES ( 'tenant-b', 'operator-a', 'dashboards.read')").execute(&pool).await.unwrap();
    assert_eq!(read_other().await, StatusCode::NOT_FOUND);
    let err = sqlx::query("DELETE FROM metadata.dashboard_revisions")
        .execute(&pool)
        .await
        .unwrap_err();
    assert_eq!(
        err.as_database_error().unwrap().code().as_deref(),
        Some("55000")
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn responsive_revisions_keep_legacy_history_and_validate_every_width(pool: PgPool) {
    let router = setup(&pool).await;
    for action in ["dashboards.read", "dashboards.create", "dashboards.edit"] {
        grant(&pool, action).await;
    }
    assert_eq!(
        send(&router, "PUT", "/revisions/1", definition()).await.0,
        StatusCode::OK
    );
    let responsive = json!({"schema_version":2,"title":"Drive","panels":[
        {"label":"Line","property_id":"electrical.voltage","version":1,"width":"wide"},
        {"label":"Bus","property_id":"electrical.voltage","version":2,"width":"standard"}
    ]});
    for bad in [json!("huge"), Value::Null, json!(1), json!({"wide":null})] {
        let mut doc = responsive.clone();
        doc["panels"][1]["width"] = bad;
        let error = sqlx::query(
            "SELECT metadata.append_dashboard ('tenant-a', 'traction', 2, 'operator-a', $1)",
        )
        .bind(&doc)
        .execute(&pool)
        .await
        .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("23514")
        );
        assert_eq!(
            send(&router, "PUT", "/revisions/2", doc).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    let mut mixed = responsive.clone();
    mixed["panels"][1] = definition()["panels"][0].clone();
    assert_eq!(
        send(&router, "PUT", "/revisions/2", mixed).await.0,
        StatusCode::BAD_REQUEST
    );
    for _ in 0..2 {
        assert_eq!(
            send(&router, "PUT", "/revisions/2", responsive.clone())
                .await
                .0,
            StatusCode::OK
        );
    }
    assert_eq!(
        send(&router, "GET", "", Value::Null).await.1["definition"],
        responsive
    );
    assert_eq!(
        send(&router, "GET", "/revisions/1", Value::Null).await.1["definition"],
        definition()
    );
    let catalogue = json!({
        "schema_version":4,"layout":responsive,"alerts":false,"instructions":"",
        "views":[{"type":"time_series"},{"type":"table"}]
    });
    assert_eq!(
        send(&router, "PUT", "/revisions/3", catalogue.clone())
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        send(&router, "GET", "", Value::Null).await.1["definition"],
        catalogue
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn portable_templates_pin_types_roles_and_signals_without_equipment_access(pool: PgPool) {
    let router = setup(&pool).await;
    for action in ["dashboards.read", "dashboards.create", "dashboards.edit"] {
        grant(&pool, action).await;
    }
    let template = json!({
      "schema_version": 3,
      "title": "Drive",
      "root_type": {
        "id": "locomotive",
        "version": 1
      },
      "component_type": {
        "id": "motor",
        "version": 2
      },
      "roles": [
        {
          "id": "motor.1",
          "version": 1,
          "required": true
        },
        {
          "id": "motor.2",
          "version": 1,
          "required": false
        }
      ],
      "panels": [
        {
          "label": "Winding",
          "property_id": "motor.temperature",
          "version": 1,
          "width": "wide",
          "kind": "integer",
          "unit": "degC",
          "required": true
        },
        {
          "label": "Running",
          "property_id": "running",
          "version": 1,
          "width": "standard",
          "kind": "boolean",
          "unit": "",
          "required": false
        }
      ]
    });
    let put = |doc| send(&router, "PUT", "/revisions/2", doc);
    assert_eq!(
        send(&router, "PUT", "/revisions/1", definition()).await.0,
        StatusCode::OK
    );
    let mut expanded = template.clone();
    expanded["roles"] = Value::Array(
        (1..=5)
            .map(|i| json!({"id":format!("motor.{i}"),"version":1,"required":true}))
            .collect(),
    );
    expanded["panels"] = json!(vec![template["panels"][0].clone(); 17]);
    let mut rejected = vec![expanded];
    for (path, bad) in [
        ("/schema_version", json!(2)),
        ("/roles/1/id", json!("motor.1")),
        ("/roles/0/required", json!(false)),
        ("/component_type/version", json!(0)),
        ("/root_type/id", json!("..")),
        ("/roles", json!([])),
        ("/panels/0/width", Value::Null),
        ("/panels/0/kind", json!("float")),
        ("/panels/1/unit", Value::Null),
        ("/panels/0/required", json!("yes")),
        (
            "/roles/0",
            json!({"id":"a","version":1,"required":true,"asset_id":"fixed"}),
        ),
    ] {
        let mut doc = template.clone();
        *doc.pointer_mut(path).unwrap() = bad;
        rejected.push(doc);
    }
    for doc in rejected {
        let error = sqlx::query(
            "SELECT metadata.append_dashboard ('tenant-a', 'traction', 2, 'operator-a', $1)",
        )
        .bind(&doc)
        .execute(&pool)
        .await
        .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("23514"),
            "{doc}"
        );
        assert_eq!(put(doc.clone()).await.0, StatusCode::BAD_REQUEST, "{doc}");
    }
    for _ in 0..2 {
        assert_eq!(put(template.clone()).await.0, StatusCode::OK);
    }
    assert_eq!(
        send(&router, "GET", "", Value::Null).await.1["definition"],
        template
    );
    assert_eq!(
        send(&router, "GET", "/revisions/1", Value::Null).await.1["definition"],
        definition()
    );
    let catalogue = json!({
        "schema_version":4,"layout":template,"alerts":true,"instructions":"Check bearing",
        "views":[{"type":"gauge","min":-20,"warning":70,"critical":90,"max":100},{"type":"status"}]
    });
    let put = |doc| send(&router, "PUT", "/revisions/3", doc);
    for (path, bad) in [
        ("/layout", catalogue.clone()),
        ("/views", json!([{"type":"value"}])),
        ("/views/0/min", json!(-2_147_483_649_i64)),
        ("/views/0/max", json!(90)),
        ("/views/0/warning", json!(1.5)),
        ("/views/1", json!({"type":"time_series"})),
        ("/views/1", json!({"type":"status","command":"run"})),
        ("/views/1/type", json!("script")),
        ("/alerts", Value::Null),
        ("/instructions", json!(" a")),
    ] {
        let mut doc = catalogue.clone();
        *doc.pointer_mut(path).unwrap() = bad;
        let error = sqlx::query(
            "SELECT metadata.append_dashboard ('tenant-a', 'traction', 3, 'operator-a', $1)",
        )
        .bind(&doc)
        .execute(&pool)
        .await
        .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("23514"),
            "{doc}"
        );
        assert_eq!(put(doc.clone()).await.0, StatusCode::BAD_REQUEST, "{doc}");
    }
    for _ in 0..2 {
        assert_eq!(put(catalogue.clone()).await.0, StatusCode::OK);
    }
    assert_eq!(
        send(&router, "GET", "", Value::Null).await.1["definition"],
        catalogue
    );
    assert_eq!(
        send(&router, "GET", "/revisions/2", Value::Null).await.1["definition"],
        template
    );
}

mod coordinated;
mod packages;
