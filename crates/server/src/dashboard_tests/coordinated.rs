use super::*;

const QUERY: &str = "/api/v1/tenants/tenant-a/telemetry/query";
async fn batch(router: &Router, path: &str, query: &Value) -> (StatusCode, Value) {
    let request = Request::post(path)
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("content-type", "application/json")
        .body(Body::from(query.to_string()))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .map(axum::http::HeaderValue::as_bytes),
        Some(b"no-store".as_slice()),
        "{status}"
    );
    let data = to_bytes(response.into_body(), 1_048_576).await.unwrap();
    (status, serde_json::from_slice(&data).unwrap())
}
fn voltage() -> Value {
    json!({"asset_id":"asset-a","property_id":"electrical.voltage","version":1})
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn telemetry_batch_preserves_scope_exact_values_and_half_open_evidence(pool: PgPool) {
    use fleetiq_projection::ProjectionMaintenance;
    let router = setup(&pool).await;
    let mut unsupported = voltage();
    unsupported["version"] = json!(2);
    let mut q = json!({"mode":{"type":"live"},"targets":[voltage(),unsupported,voltage()]});
    let (status, pending) = batch(&router, QUERY, &q).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pending["pending"], true);
    assert_eq!(pending["series"].as_array().unwrap().len(), 2);
    assert_eq!(pending["series"][1]["coverage"], "unavailable");
    assert_eq!(pending["series"][1]["changes"], json!([]));
    fleetiq_postgres::PostgresCurrentStateRepository::new(pool.clone())
        .tick()
        .await
        .unwrap();
    let (status, live) = batch(&router, QUERY, &q).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(live["pending"], false);
    assert_eq!(
        live["series"][0]["changes"][0]["value"]["value"],
        "9223372036854775807"
    );
    q["mode"] = json!({"type":"window","start_at_ms":"1000","end_at_ms":"2000","columns":2});
    let (status, history) = batch(&router, QUERY, &q).await;
    assert_eq!(status, StatusCode::OK);
    let series = &history["series"][0];
    assert_eq!(series["coverage"], "hot");
    assert_eq!(series["changes"][0]["event_at_ms"], "1000");
    assert_eq!(series["buckets"][0]["max"], "9223372036854775807");
    assert_eq!(series["buckets"][0]["count"], 1);
    assert_eq!(series["buckets"][1]["min"], Value::Null);
    let spec: Value =
        serde_json::from_str(include_str!("../../../../contracts/http/dist/openapi.json")).unwrap();
    let schema = json!({"components":{"schemas":spec["components"]["schemas"]},"$ref":"#/components/schemas/TelemetryFrame"});
    let check = jsonschema::validator_for(&schema).unwrap();
    assert!(check.is_valid(&live) && check.is_valid(&history));
    q["mode"]["end_at_ms"] = json!("2001");
    let both = batch(&router, QUERY, &q).await.1;
    assert_eq!(both["series"][0]["changes"].as_array().unwrap().len(), 2);
    assert_eq!(both["series"][0]["changes"][0]["event_at_ms"], "2000");
    q["targets"] = json!([voltage()]);
    q["targets"][0]["binding"] =
        json!({"id":"binding-1","revision":"1","start_ms":"1500","end_ms":null});
    let clipped = batch(&router, QUERY, &q).await.1;
    assert_eq!(clipped["series"][0]["changes"].as_array().unwrap().len(), 1);
    assert_eq!(clipped["series"][0]["buckets"][0]["max"], Value::Null);
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn telemetry_batch_rejects_bad_scopes_excess_and_revocation(pool: PgPool) {
    let router = setup(&pool).await;
    let q = json!({"mode":{"type":"live"},"targets":[voltage()]});
    let guarded = app(
        &pool,
        MutationGuard::Browser {
            public_origin: "https://web.test".into(),
        },
    );
    assert_eq!(batch(&guarded, QUERY, &q).await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        batch(&router, &QUERY.replace("tenant-a", "tenant-b"), &q)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    for invalid in [
        json!({"mode":{"type":"live"},"targets":[]}),
        json!({"mode":{"type":"live"},"targets":vec![voltage();101]}),
        json!({"mode":{"type":"window","start_at_ms":"0","end_at_ms":"604800001","columns":1},"targets":[voltage()]}),
        json!({"mode":{"type":"live","extra":3},"targets":[voltage()]}),
    ] {
        assert_eq!(
            batch(&router, QUERY, &invalid).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    sqlx::query("DELETE FROM identity.tenant_action_grants WHERE action = 'telemetry.read'")
        .execute(&pool)
        .await
        .unwrap();
    let (status, body) = batch(&router, QUERY, &q).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.get("series").is_none());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn telemetry_batch_bounds_ties_and_excludes_uncertain_measurements(pool: PgPool) {
    let router = setup(&pool).await;
    sqlx::raw_sql(include_str!("uncertain.sql"))
        .execute(&pool)
        .await
        .unwrap();
    let mut keys = vec![voltage()];
    for i in 1..100 {
        let mut key = voltage();
        key["asset_id"] = json!(format!("absent-{i}"));
        keys.push(key);
    }
    let q = json!({"mode":{"type":"window","start_at_ms":"0","end_at_ms":"2001","columns":1},"targets":keys});
    let (status, result) = batch(&router, QUERY, &q).await;
    assert_eq!(status, StatusCode::OK);
    let series = &result["series"][0];
    assert_eq!(series["coverage"], "partial");
    assert_eq!(series["samples"], 20);
    assert_eq!(series["changes"].as_array().unwrap().len(), 8);
    assert_eq!(series["changes"][0]["quality"], "uncertain");
    assert_eq!(series["buckets"][0]["excluded"], 20);
    assert_eq!(series["buckets"][0]["max"], Value::Null);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn telemetry_batch_reuses_live_query_across_a_full_projection_rebuild(pool: PgPool) {
    use fleetiq_projection::ProjectionMaintenance;
    let router = setup(&pool).await;
    let repo = fleetiq_postgres::PostgresCurrentStateRepository::new(pool.clone());
    let tenant = fleetiq_domain::TenantId::new("tenant-a").unwrap();
    repo.rebuild(&tenant).await.unwrap();
    let single = json!({"mode":{"type":"live"},"targets":[voltage()]});
    for _ in 0..6 {
        assert_eq!(batch(&router, QUERY, &single).await.0, StatusCode::OK);
    }
    sqlx::raw_sql(include_str!("populated.sql"))
        .execute(&pool)
        .await
        .unwrap();
    repo.rebuild(&tenant).await.unwrap();
    let targets=(0..100).rev().map(|n| json!({"asset_id":format!("unit-{n}"),"property_id":"electrical.voltage","version":1})).collect::<Vec<_>>();
    let request = json!({"mode":{"type":"live"},"targets":targets});
    let expected = batch(&router, QUERY, &request).await;
    assert_eq!(expected.0, StatusCode::OK);
    let series = expected.1["series"].as_array().unwrap();
    assert_eq!(series.len(), 100);
    for (n, item) in (0..100).rev().zip(series) {
        let c = &item["changes"][0];
        assert_eq!(c["asset_id"], format!("unit-{n}"));
        assert_eq!(c["binding_id"], format!("supply-{n}"));
        assert_eq!(c["value"]["value"], (100 + n).to_string());
    }
    viewer_burst(&router, &request, &expected.1["series"]).await;
    sqlx::query("DELETE FROM identity.tenant_action_grants WHERE action = 'telemetry.read'")
        .execute(&pool)
        .await
        .unwrap();
    let (status, denied) = batch(&router, QUERY, &request).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(denied.get("series").is_none());
    grant(&pool, "telemetry.read").await;
    assert_eq!(
        batch(&router, QUERY, &request).await.1["series"],
        expected.1["series"]
    );
}

async fn viewer_burst(router: &Router, request: &Value, expected: &Value) {
    let mut group = tokio::task::JoinSet::new();
    for _ in 0..50 {
        let app = router.clone();
        let query = request.clone();
        group.spawn(async move { batch(&app, QUERY, &query).await });
    }
    let mut completed = 0;
    while let Some(task) = group.join_next().await {
        let (status, body) = task.unwrap();
        match status {
            StatusCode::OK => {
                completed += 1;
                assert_eq!(body["tenant_id"], "tenant-a");
                assert_eq!(&body["series"], expected);
            }
            StatusCode::TOO_MANY_REQUESTS => assert!(body.get("series").is_none()),
            unexpected => panic!("unexpected burst response {unexpected}"),
        }
    }
    assert!(completed > 0);
    let (status, denied) = batch(router, &QUERY.replace("tenant-a", "tenant-b"), request).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(denied.get("series").is_none());
}
