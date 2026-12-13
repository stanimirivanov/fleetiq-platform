//! Listener authorization for tenant administration and browser session routes.
use super::super::provider::trust_tests::configured_browser_router;
use super::*;
use axum::Router;
use serde_json::{Value, json};
fn mutation(path: &str, payload: &Value) -> Request<Body> {
    Request::post(path)
        .header(
            header::COOKIE,
            secret_cookie(SESSION_COOKIE, SESSION_SECRET),
        )
        .header(header::ORIGIN, ORIGIN)
        .header("x-fleetiq-csrf", "1")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap()
}
async fn assert_browser_mutation_rejected_without_exact_headers(
    app: &Router,
    path: &str,
    payload: &Value,
) -> Result<(), Box<dyn Error>> {
    for (name, invalid) in [
        ("origin", "https://fleet.example/"),
        ("x-fleetiq-csrf", "0"),
    ] {
        let mut missing = mutation(path, payload);
        missing.headers_mut().remove(name);
        let mut duplicate = mutation(path, payload);
        let value = duplicate.headers()[name].clone();
        duplicate.headers_mut().append(name, value);
        let mut bad = mutation(path, payload);
        bad.headers_mut().insert(name, invalid.parse()?);
        for (case, request) in [
            ("missing", missing),
            ("duplicate", duplicate),
            ("invalid", bad),
        ] {
            let response = app.clone().oneshot(request).await?;
            assert_eq!(
                response.status(),
                StatusCode::FORBIDDEN,
                "{path}: {case} {name}"
            );
        }
    }
    let mut mixed = mutation(path, payload);
    mixed.headers_mut().insert(
        header::AUTHORIZATION,
        format!("Bearer {SESSION_SECRET}").parse()?,
    );
    let response = app.clone().oneshot(mixed).await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
    Ok(())
}

async fn provisioning_counts(pool: &PgPool) -> sqlx::Result<(i64, i64, i64)> {
    let tenants = sqlx::query_scalar!("SELECT count(*) AS \"count!\" FROM metadata.tenants")
        .fetch_one(pool)
        .await?;
    let grants =
        sqlx::query_scalar!("SELECT count(*) AS \"count!\" FROM identity.tenant_action_grants")
            .fetch_one(pool)
            .await?;
    let audit =
        sqlx::query_scalar!("SELECT count(*) AS \"count!\" FROM identity.tenant_provisionings")
            .fetch_one(pool)
            .await?;
    Ok((tenants, grants, audit))
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn tenant_commands_require_browser_guard_and_fresh_operation_authority(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    fleetiq_identity::PlatformBootstrapService::new(
        fleetiq_postgres::PostgresPlatformBootstrap::new(pool.clone()),
    )
    .bootstrap(&fleetiq_identity::PlatformBootstrapRequest::new(
        ActorId::new("actor-a")?,
        identity(),
        UnixTimeMillis::new(100),
    ))
    .await?;
    let (app, browser_config) = configured_browser_router(pool.clone()).await?;
    seed_session_with_config(&pool, &browser_config, ACTIVE_SESSION_EXPIRES_AT).await?;
    let tenants = "/api/v1/admin/tenants";
    let lifecycle = "/api/v1/admin/tenants/tenant-a/lifecycle";
    let provision = json!({"provisioning_id":"browser-a","tenant_id":"tenant-a","initial_administrator_actor_id":"actor-a"});
    let suspend = json!({"change_id":"suspend-a","state":"suspended"});
    assert_browser_mutation_rejected_without_exact_headers(&app, tenants, &provision).await?;
    assert_eq!(provisioning_counts(&pool).await?, (0, 0, 0));
    assert_eq!(
        app.clone()
            .oneshot(mutation(tenants, &provision))
            .await?
            .status(),
        StatusCode::CREATED
    );
    assert_eq!(provisioning_counts(&pool).await?, (1, 3, 1));
    let cookie = secret_cookie(SESSION_COOKIE, SESSION_SECRET);
    let assets = "/api/v1/tenants/tenant-a/assets";
    let audit = "/api/v1/admin/tenant-lifecycle-changes";
    assert_eq!(
        app.clone()
            .oneshot(request(assets, Some(&cookie)))
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        app.clone()
            .oneshot(mutation(lifecycle, &suspend))
            .await?
            .status(),
        StatusCode::OK
    );
    let activate = json!({"change_id":"activate-a","state":"active"});
    assert_browser_mutation_rejected_without_exact_headers(&app, lifecycle, &activate).await?;
    assert!(
        !sqlx::query_scalar!("SELECT is_active FROM metadata.tenants WHERE tenant_id = 'tenant-a'")
            .fetch_one(&pool)
            .await?
    );
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) AS \"count!\" FROM identity.tenant_lifecycle_changes")
            .fetch_one(&pool)
            .await?,
        1
    );
    assert_eq!(
        app.clone()
            .oneshot(request(assets, Some(&cookie)))
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    for path in [tenants, audit] {
        assert_eq!(
            app.clone()
                .oneshot(request(path, Some(&cookie)))
                .await?
                .status(),
            StatusCode::OK
        );
    }
    sqlx::query!(
        r"
        DELETE FROM identity.platform_action_grants
        WHERE actor_id = 'actor-a'
            AND action = 'tenant.provision'
        "
    )
    .execute(&pool)
    .await?;
    let provision_other = json!({"provisioning_id":"browser-b","tenant_id":"tenant-b","initial_administrator_actor_id":"actor-a"});
    for payload in [&provision, &provision_other] {
        assert_eq!(
            app.clone()
                .oneshot(mutation(tenants, payload))
                .await?
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    assert_eq!(provisioning_counts(&pool).await?, (1, 3, 1));
    assert_eq!(
        app.clone()
            .oneshot(mutation(lifecycle, &activate))
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        app.clone()
            .oneshot(request(assets, Some(&cookie)))
            .await?
            .status(),
        StatusCode::OK
    );
    sqlx::query!(
        r"
        DELETE FROM identity.platform_action_grants
        WHERE actor_id = 'actor-a'
            AND action = 'tenant.lifecycle.manage'
        "
    )
    .execute(&pool)
    .await?;
    let suspend_again = json!({"change_id":"suspend-b","state":"suspended"});
    for req in [
        mutation(lifecycle, &activate),
        mutation(lifecycle, &suspend_again),
        request(tenants, Some(&cookie)),
        request(audit, Some(&cookie)),
    ] {
        let response = app.clone().oneshot(req).await?;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
    }
    assert!(
        sqlx::query_scalar!("SELECT is_active FROM metadata.tenants WHERE tenant_id = 'tenant-a'")
            .fetch_one(&pool)
            .await?
    );
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) AS \"count!\" FROM identity.tenant_lifecycle_changes")
            .fetch_one(&pool)
            .await?,
        2
    );
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn workload_listener_requires_bearer_and_leaves_browser_sessions_alone(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed_identity(&pool).await?;
    seed_session(&pool, ACTIVE_SESSION_EXPIRES_AT).await?;
    fleetiq_identity::PlatformBootstrapService::new(
        fleetiq_postgres::PostgresPlatformBootstrap::new(pool.clone()),
    )
    .bootstrap(&fleetiq_identity::PlatformBootstrapRequest::new(
        ActorId::new("workload-operator")?,
        ExternalIdentity::new(
            IdentityAuthorityId::new("workload")?,
            ExternalIdentitySubject::new("operator")?,
        ),
        UnixTimeMillis::new(100),
    ))
    .await?;
    let token = "a".repeat(64);
    let config = crate::ServerConfig::from_values("postgres://unused/test", "127.0.0.1:0")?
        .with_bearer_identity(&token, "workload", "operator")?;
    let app = crate::application_router(pool.clone(), &config).await?;
    let bearer = format!("Bearer {token}");
    let invalid = format!("Bearer {}", "c".repeat(64));
    let cookie = secret_cookie(SESSION_COOKIE, SESSION_SECRET);
    let tenants = "/api/v1/admin/tenants";
    let provision = json!({"provisioning_id":"workload-a","tenant_id":"tenant-a","initial_administrator_actor_id":"workload-operator"});
    let provision_request = || {
        Request::post(tenants)
            .header(header::COOKIE, &cookie)
            .header(header::CONTENT_TYPE, "application/json")
    };
    let credential_cases: [(&str, &[&str]); 3] = [
        ("missing bearer", &[]),
        ("invalid bearer", &[&invalid]),
        ("duplicate bearer", &[&bearer, &bearer]),
    ];
    for (case, credentials) in credential_cases {
        let mut request = provision_request();
        for credential in credentials {
            request = request.header(header::AUTHORIZATION, *credential);
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::from(provision.to_string()))?)
            .await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{case}");
        assert_eq!(
            response.headers()[header::WWW_AUTHENTICATE],
            "Bearer realm=\"FleetIQ\""
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    }
    assert_eq!(provisioning_counts(&pool).await?, (0, 0, 0));

    let response = app
        .clone()
        .oneshot(
            provision_request()
                .header(header::AUTHORIZATION, &bearer)
                .body(Body::from(provision.to_string()))?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(provisioning_counts(&pool).await?, (1, 3, 1));
    assert_eq!(
        sqlx::query_scalar!("SELECT provisioner_actor_id FROM identity.tenant_provisionings")
            .fetch_one(&pool)
            .await?,
        "workload-operator"
    );

    for request in [
        Request::get(tenants).header(header::AUTHORIZATION, &bearer),
        Request::get("/api/v1"),
    ] {
        let response = app.clone().oneshot(request.body(Body::empty())?).await?;
        assert_eq!(response.status(), StatusCode::OK);
    }

    let session = "/api/v1/auth/session";
    for request in [
        Request::get(session),
        Request::post("/api/v1/auth/logout")
            .header(header::ORIGIN, ORIGIN)
            .header("x-fleetiq-csrf", "1"),
    ] {
        let response = app
            .clone()
            .oneshot(
                request
                    .header(header::AUTHORIZATION, &bearer)
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    let browser = router(pool, Arc::new(AtomicUsize::new(0)));
    let mut mixed = request(session, Some(&cookie));
    mixed
        .headers_mut()
        .insert(header::AUTHORIZATION, bearer.parse()?);
    let response = browser.clone().oneshot(mixed).await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
    let response = browser.oneshot(request(session, Some(&cookie))).await?;
    assert_eq!(response.status(), StatusCode::OK);
    Ok(())
}
