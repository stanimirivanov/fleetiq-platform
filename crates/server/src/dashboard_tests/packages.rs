use super::{grant, send, setup};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

fn template() -> Value {
    json!({"schema_version":3,"title":"Drive",
    "root_type":{"id":"equipment","version":1},"component_type":{"id":"equipment","version":1},
    "roles":[{"id":"motor","version":1,"required":true}],
    "panels":[{"label":"Line","property_id":"electrical.voltage","version":1,"width":"standard","kind":"integer","unit":"volt","required":true}]})
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn packages_require_independent_review_and_publish_exactly_once(pool: PgPool) {
    let router = setup(&pool).await;
    for action in ["dashboards.read", "dashboards.create"] {
        grant(&pool, action).await;
    }
    let post = |v| send(&router, "POST", "/packages", v);
    assert_eq!(
        send(&router, "PUT", "/revisions/1", template()).await.0,
        StatusCode::OK
    );
    let review =
        json!({"action":"review","revision":1,"publisher":"rail","note":"Validated drive"});
    assert_eq!(post(review.clone()).await.0, StatusCode::FORBIDDEN);
    grant(&pool, "dashboards.review").await;
    assert_eq!(post(review.clone()).await.0, StatusCode::CONFLICT);
    grant(&pool, "dashboards.publish").await;
    let publish = json!({"action":"publish","revision":1,"digest":"0".repeat(64)});
    assert_eq!(post(publish.clone()).await.0, StatusCode::CONFLICT);
    let reviewer = reviewer(&pool).await;
    let (status, receipt) = send(&reviewer, "POST", "/packages", review.clone()).await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert_eq!(receipt["reviewer"], "reviewer");
    assert_eq!(
        send(&reviewer, "POST", "/packages", review).await.1,
        receipt
    );
    assert_eq!(post(publish).await.0, StatusCode::CONFLICT);
    let publish = json!({"action":"publish","revision":1,"digest":receipt["digest"]});
    let result = post(publish.clone()).await;
    assert_eq!(result.0, StatusCode::OK);
    assert_eq!(result.1["published_by"], "operator-a");
    assert_eq!(post(publish).await, result);
    let export = json!({"action":"export","revision":1});
    assert_eq!(post(export.clone()).await.0, StatusCode::FORBIDDEN);
    grant(&pool, "dashboards.distribute").await;
    let (status, package) = post(export).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(package["digest"], receipt["digest"]);
    let manifest: Value = serde_json::from_str(package["file"].as_str().unwrap()).unwrap();
    assert_eq!(
        manifest,
        json!({"format":1,"publisher":"rail","dashboard_id":"traction","revision":1,"definition":template()})
    );
}

async fn reviewer(pool: &PgPool) -> axum::Router {
    sqlx::raw_sql(include_str!("reviewer.sql"))
        .execute(pool)
        .await
        .unwrap();
    super::as_subject(
        pool,
        crate::mutation_guard::MutationGuard::Workload,
        "reviewer",
    )
}

async fn file(pool: &PgPool, revision: u32, definition: Value) -> (String, String) {
    use sha2::{Digest, Sha256};
    use std::fmt::Write;
    let manifest = json!({"format":1,"publisher":"rail","dashboard_id":"traction","revision":revision,"definition":definition});
    let file: String = sqlx::query_scalar("SELECT $1::jsonb::text")
        .bind(manifest)
        .fetch_one(pool)
        .await
        .unwrap();
    let mut digest = String::new();
    for byte in Sha256::digest(file.as_bytes()) {
        write!(&mut digest, "{byte:02x}").unwrap();
    }
    (file, digest)
}

async fn customer(pool: &PgPool) -> (axum::Router, axum::Router) {
    let router = setup(pool).await;
    sqlx::raw_sql(include_str!("installation.sql"))
        .execute(pool)
        .await
        .unwrap();
    for permission in ["dashboards.read", "metadata.read", "dashboards.install"] {
        grant(pool, permission).await;
    }
    (router, reviewer(pool).await)
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn adoption_requires_trust_and_exact_compatibility(pool: PgPool) {
    let (router, reviewer) = customer(&pool).await;
    let post = |v| send(&router, "POST", "/packages", v);
    let approve = |digest: &str| {
        send(
            &reviewer,
            "POST",
            "/packages",
            json!({"action":"approve","publisher":"rail","digest":digest}),
        )
    };
    let (package, digest) = file(&pool, 1, template()).await;
    let install = json!({"action":"install","asset_id":"asset-b","file":package});
    assert_eq!(post(install.clone()).await.0, StatusCode::CONFLICT);
    assert_eq!(approve(&digest).await.0, StatusCode::OK);
    let tampered = package.replace("Drive", "Modified");
    assert_eq!(
        post(json!({"action":"install","asset_id":"asset-b","file":tampered}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    let inspect = json!({"action":"inspect","asset_id":"asset-a","file":package});
    assert_eq!(post(inspect).await.1["reason"], "Required position absent");
    assert_eq!(
        post(json!({"action":"install","asset_id":"asset-a","file":package}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    let mut broken = template();
    broken["panels"][0]["unit"] = json!("amp");
    let (bad, wrong) = file(&pool, 2, broken).await;
    assert_eq!(approve(&wrong).await.0, StatusCode::OK);
    assert_eq!(
        post(json!({"action":"inspect","asset_id":"asset-b","file":bad}))
            .await
            .1["reason"],
        "Kind or unit mismatch"
    );
    grant(&pool, "dashboards.review").await;
    let (other, own) = file(&pool, 3, template()).await;
    assert_eq!(
        post(json!({"action":"approve","publisher":"rail","digest":own}))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        post(json!({"action":"install","asset_id":"asset-b","file":other}))
            .await
            .0,
        StatusCode::CONFLICT
    );
    let result = post(install.clone()).await;
    assert_eq!(result.0, StatusCode::OK, "{}", result.1);
    assert_eq!(post(install).await, result);
    assert_eq!(
        post(json!({"action":"resolve","asset_id":"asset-b","generation":0}))
            .await
            .1["generation"],
        0
    );
    assert_eq!(
        post(json!({"action":"activate","asset_id":"asset-b","digest":digest,"generation":0}))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn assignment_keeps_history_and_rejects_stale_requests(pool: PgPool) {
    let (router, reviewer) = customer(&pool).await;
    grant(&pool, "dashboards.assign").await;
    let post = |v| send(&router, "POST", "/packages", v);
    let mut versions = Vec::new();
    for revision in 1..=2 {
        let (package, digest) = file(&pool, revision, template()).await;
        assert_eq!(
            send(
                &reviewer,
                "POST",
                "/packages",
                json!({"action":"approve","publisher":"rail","digest":digest})
            )
            .await
            .0,
            StatusCode::OK
        );
        assert_eq!(
            post(json!({"action":"install","asset_id":"asset-b","file":package}))
                .await
                .0,
            StatusCode::OK
        );
        versions.push(digest);
    }
    let change = |action: &str, idx: usize, generation: u32| {
        post(
            json!({"action":action,"asset_id":"asset-b","digest":versions[idx],"generation":generation}),
        )
    };
    let resolve = |generation: u32| {
        post(json!({"action":"resolve","asset_id":"asset-b","generation":generation}))
    };
    assert_eq!(change("rollback", 0, 0).await.0, StatusCode::CONFLICT);
    let first = change("activate", 0, 0).await;
    assert_eq!(first.0, StatusCode::OK);
    assert_eq!(first, change("activate", 0, 0).await);
    assert_eq!(change("activate", 1, 0).await.0, StatusCode::CONFLICT);
    let second = change("activate", 1, 1).await;
    assert_eq!(second.1["manifest"]["revision"], 2);
    assert_eq!(change("rollback", 0, 2).await.1["generation"], 3);
    assert_eq!(resolve(0).await.1["digest"], versions[0]);
    assert_eq!(
        post(json!({"action":"retire","asset_id":"asset-b","generation":3}))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        resolve(0).await.1,
        json!({"generation":4,"digest":null,"manifest":null})
    );
    assert_eq!(resolve(2).await, second);
    assert_eq!(resolve(99).await.0, StatusCode::CONFLICT);
    let library = post(json!({"action":"library","asset_id":"asset-b"}))
        .await
        .1;
    assert_eq!(library["history"][1]["action"], "rollback");
    assert_eq!(library["installed"].as_array().unwrap().len(), 2);
}
