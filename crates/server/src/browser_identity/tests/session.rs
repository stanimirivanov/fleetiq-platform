//! Current identity binding and CSRF-protected session revocation.

use super::*;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn sessions_recheck_expiry_activation_and_original_actor_mapping(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed_identity(&pool).await?;
    seed_session(
        &pool,
        UnixTimeMillis::new(now().expect("test clock").get() - 1),
    )
    .await?;
    let authentication = BrowserRequestAuthenticator::new(pool.clone(), &config());
    let headers = request("/", Some(&secret_cookie(SESSION_COOKIE, SESSION_SECRET)))
        .into_parts()
        .0
        .headers;
    assert!(authentication.authenticate(&headers).await.is_err());
    PostgresBrowserIdentityRepository::new(pool.clone())
        .delete_session(&digest(SESSION_SECRET))
        .await?;
    seed_session(
        &pool,
        UnixTimeMillis::new(now().expect("test clock").get() + 60_000),
    )
    .await?;
    assert_eq!(
        authentication
            .authenticate(&headers)
            .await
            .map_err(|_| "authentication failed")?
            .actor_id()
            .as_str(),
        "actor-a"
    );
    for (issuer, client_id, authority) in [
        ("https://different.example", "client", "workforce"),
        ("https://identity.example", "different-client", "workforce"),
        ("https://identity.example", "client", "different-authority"),
    ] {
        let changed =
            BrowserIdentityConfig::from_values(ORIGIN, issuer, client_id, "secret", authority)?;
        assert!(
            BrowserRequestAuthenticator::new(pool.clone(), &changed)
                .authenticate(&headers)
                .await
                .is_err()
        );
    }
    let rotated_secret = BrowserIdentityConfig::from_values(
        ORIGIN,
        "https://identity.example",
        "client",
        "rotated-secret",
        "workforce",
    )?;
    assert!(
        BrowserRequestAuthenticator::new(pool.clone(), &rotated_secret)
            .authenticate(&headers)
            .await
            .is_ok()
    );
    sqlx::query!("UPDATE identity.actors SET is_active = FALSE WHERE actor_id = 'actor-a'")
        .execute(&pool)
        .await?;
    assert!(authentication.authenticate(&headers).await.is_err());
    sqlx::query!("UPDATE identity.actors SET is_active = TRUE WHERE actor_id = 'actor-a'")
        .execute(&pool)
        .await?;
    sqlx::query!(
        r"
        UPDATE
            identity.external_actor_identities
        SET actor_id = 'actor-b'
        WHERE authority_id = 'workforce'
            AND subject = 'operator-1'
        "
    )
    .execute(&pool)
    .await?;
    assert!(authentication.authenticate(&headers).await.is_err());
    sqlx::query!(
        r"
        UPDATE
            identity.external_actor_identities
        SET actor_id = 'actor-a'
        WHERE authority_id = 'workforce'
            AND subject = 'operator-1'
        "
    )
    .execute(&pool)
    .await?;
    let mut ambiguous = headers.clone();
    ambiguous.insert(header::AUTHORIZATION, "Bearer workload".parse()?);
    assert!(authentication.authenticate(&ambiguous).await.is_err());
    sqlx::query!(
        r"
        DELETE FROM identity.external_actor_identities
        WHERE authority_id = 'workforce'
            AND subject = 'operator-1'
        "
    )
    .execute(&pool)
    .await?;
    assert!(authentication.authenticate(&headers).await.is_err());
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn logout_requires_exact_origin_and_custom_csrf_header_then_revokes(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed_identity(&pool).await?;
    seed_session(&pool, ACTIVE_SESSION_EXPIRES_AT).await?;
    let repository = PostgresBrowserIdentityRepository::new(pool.clone());
    let session_digest = digest(SESSION_SECRET);
    let original_session = repository
        .find_session(&session_digest, now().expect("test clock"))
        .await?
        .expect("seeded browser session");
    let exchanges = Arc::new(AtomicUsize::new(0));
    let app = router(pool, exchanges.clone());
    let login = app
        .clone()
        .oneshot(request("/api/v1/auth/login", None))
        .await?;
    assert_eq!(login.status(), StatusCode::SEE_OTHER);
    let login_cookie = login.headers()[header::SET_COOKIE]
        .to_str()?
        .split(';')
        .next()
        .unwrap();
    let session_cookie = secret_cookie(SESSION_COOKIE, SESSION_SECRET);
    let cookies = format!("{login_cookie}; {session_cookie}");
    let logout = || Request::post("/api/v1/auth/logout").header(header::COOKIE, &cookies);

    let unsupported = app
        .clone()
        .oneshot(request("/api/v1/auth/logout", None))
        .await?;
    assert_eq!(unsupported.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(unsupported.headers()[header::ALLOW], "POST");
    assert_eq!(unsupported.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        unsupported.headers()[header::REFERRER_POLICY],
        "no-referrer"
    );
    let guard_cases: [(&str, &[&str], &[&str]); 6] = [
        ("missing Origin", &[], &["1"]),
        ("non-exact Origin", &["https://fleet.example/"], &["1"]),
        ("duplicate Origin", &[ORIGIN, ORIGIN], &["1"]),
        ("missing CSRF marker", &[ORIGIN], &[]),
        ("invalid CSRF marker", &[ORIGIN], &["0"]),
        ("duplicate CSRF marker", &[ORIGIN], &["1", "1"]),
    ];
    for (case, origins, csrf_values) in guard_cases {
        let mut request = logout();
        for origin in origins {
            request = request.header(header::ORIGIN, *origin);
        }
        for csrf in csrf_values {
            request = request.header("x-fleetiq-csrf", *csrf);
        }
        let response = app.clone().oneshot(request.body(Body::empty())?).await?;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{case}");
        assert!(
            !response.headers().contains_key(header::SET_COOKIE),
            "{case}"
        );
    }
    let mixed = app
        .clone()
        .oneshot(
            logout()
                .header(header::ORIGIN, ORIGIN)
                .header("x-fleetiq-csrf", "1")
                .header(header::AUTHORIZATION, "Bearer workload")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(mixed.status(), StatusCode::UNAUTHORIZED);
    assert!(!mixed.headers().contains_key(header::WWW_AUTHENTICATE));
    assert!(!mixed.headers().contains_key(header::SET_COOKIE));
    assert_eq!(
        repository
            .find_session(&session_digest, now().expect("test clock"))
            .await?,
        Some(original_session)
    );

    let callback = app
        .clone()
        .oneshot(request(
            "/api/v1/auth/callback?code=valid-code&state=test-state",
            Some(login_cookie),
        ))
        .await?;
    assert_eq!(callback.status(), StatusCode::SEE_OTHER);
    assert_eq!(exchanges.load(Ordering::SeqCst), 1);

    let response = app
        .clone()
        .oneshot(
            Request::post("/api/v1/auth/logout")
                .header(header::ORIGIN, ORIGIN)
                .header("x-fleetiq-csrf", "1")
                .header(header::COOKIE, &session_cookie)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .count(),
        2
    );
    assert!(
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .all(|value| value.to_str().unwrap().contains("Max-Age=0"))
    );
    let repeated = app
        .clone()
        .oneshot(
            Request::post("/api/v1/auth/logout")
                .header(header::ORIGIN, ORIGIN)
                .header("x-fleetiq-csrf", "1")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(repeated.status(), StatusCode::NO_CONTENT);
    let after = app
        .oneshot(request(
            "/api/v1/auth/session",
            Some(&secret_cookie(SESSION_COOKIE, SESSION_SECRET)),
        ))
        .await?;
    assert_eq!(after.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn live_delivery_reauthenticates_a_revoked_browser_session(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    use futures_util::StreamExt;
    seed_identity(&pool).await?;
    sqlx::raw_sql(include_str!(
        "../../../../postgres/tests/property_history/topology.sql"
    ))
    .execute(&pool)
    .await?;
    sqlx::query!(
        r"
        INSERT INTO identity.tenant_action_grants (
            tenant_id,
            actor_id,
            action)
        VALUES (
            'tenant-a',
            'actor-a',
            'telemetry.read')
        "
    )
    .execute(&pool)
    .await?;
    seed_session(
        &pool,
        UnixTimeMillis::new(now().expect("test clock").get() + 60_000),
    )
    .await?;
    let app = crate::live_updates::router(
        pool.clone(),
        BrowserRequestAuthenticator::new(pool.clone(), &config()),
    );
    let response = app
        .oneshot(request(
            "/api/v1/tenants/tenant-a/assets/asset-a/properties/electrical.voltage/versions/1/live",
            Some(&secret_cookie(SESSION_COOKIE, SESSION_SECRET)),
        ))
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body().into_data_stream();
    let first = body.next().await.ok_or("missing initial event")??;
    assert!(std::str::from_utf8(&first)?.contains("event: snapshot"));
    PostgresBrowserIdentityRepository::new(pool)
        .delete_session(&digest(SESSION_SECRET))
        .await?;
    let control = tokio::time::timeout(std::time::Duration::from_secs(15), body.next())
        .await?
        .ok_or("missing session control")??;
    assert!(std::str::from_utf8(&control)?.contains("authentication_required"));
    assert!(!std::str::from_utf8(&control)?.contains("id:"));
    Ok(())
}
