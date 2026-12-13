//! Browser identity rotation through the application router and real session storage.

#[cfg(unix)]
mod pilot;
use axum::{Router, response::Response};
use cookie::{Cookie, SameSite};
use serde_json::{Value, json};
use url::Url;

use super::{
    super::provider::trust_tests::{AUTHORITY, CLIENT_ID, CLIENT_SECRET, Fixture},
    *,
};

async fn configured_application_router(
    pool: &PgPool,
    browser_config: BrowserIdentityConfig,
) -> Result<Router, Box<dyn Error>> {
    let server_config = crate::ServerConfig::from_values("postgres://unused/test", "127.0.0.1:0")?
        .with_browser_identity(browser_config)?;
    Ok(crate::application_router(pool.clone(), &server_config).await?)
}

struct PendingLogin {
    state: String,
    nonce: String,
    login_cookie: String,
}

impl PendingLogin {
    async fn start(app: &Router) -> Result<Self, Box<dyn Error>> {
        let response = app
            .clone()
            .oneshot(request("/api/v1/auth/login", None))
            .await?;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_private_response(&response);
        let redirect = Url::parse(response.headers()[header::LOCATION].to_str()?)?;
        let parameter = |key| {
            redirect
                .query_pairs()
                .find_map(|(name, value)| (name == key).then(|| value.into_owned()))
                .expect("OIDC authorization parameter")
        };
        let state = parameter("state");
        let nonce = parameter("nonce");
        let value = opaque_cookie(&response, LOGIN_COOKIE);
        assert_ne!(value, state);
        assert_ne!(value, nonce);
        Ok(Self {
            state,
            nonce,
            login_cookie: secret_cookie(LOGIN_COOKIE, &value),
        })
    }

    async fn callback(&self, app: &Router, code: &str) -> Result<Response, Box<dyn Error>> {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("code", code)
            .append_pair("state", &self.state)
            .finish();
        let path = format!("/api/v1/auth/callback?{query}");
        Ok(app
            .clone()
            .oneshot(request(&path, Some(&self.login_cookie)))
            .await?)
    }

    async fn finish(
        &self,
        app: &Router,
        issuer: &Fixture,
        code: &str,
    ) -> Result<String, Box<dyn Error>> {
        issuer.stage_token(code, &issuer.issuer, CLIENT_ID, &self.nonce)?;
        session_cookie(self.callback(app, code).await?).await
    }
}

fn assert_private_response(response: &Response) {
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(response.headers()[header::REFERRER_POLICY], "no-referrer");
}

fn response_cookie<'a>(response: &'a Response, name: &str) -> Cookie<'a> {
    let cookie = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| Cookie::parse(value.to_str().unwrap()).unwrap())
        .find(|cookie| cookie.name() == name)
        .expect("browser identity cookie");
    assert_eq!(cookie.secure(), Some(true));
    assert_eq!(cookie.http_only(), Some(true));
    assert_eq!(cookie.same_site(), Some(SameSite::Lax));
    assert_eq!(cookie.path(), Some("/"));
    assert_eq!(cookie.domain(), None);
    cookie
}

fn opaque_cookie(response: &Response, name: &str) -> String {
    let cookie = response_cookie(response, name);
    let value = cookie.value();
    assert_eq!(value.len(), 64);
    assert!(value.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert!(cookie.max_age().expect("cookie max age").is_positive());
    value.to_owned()
}

async fn session_cookie(response: Response) -> Result<String, Box<dyn Error>> {
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::LOCATION], "/");
    assert_private_response(&response);
    let value = opaque_cookie(&response, SESSION_COOKIE);
    let cleared_login = response_cookie(&response, LOGIN_COOKIE);
    assert_eq!(cleared_login.value(), "");
    assert_eq!(
        cleared_login
            .max_age()
            .expect("cleared login max age")
            .whole_seconds(),
        0
    );
    assert!(to_bytes(response.into_body(), 4_096).await?.is_empty());
    Ok(secret_cookie(SESSION_COOKIE, &value))
}

async fn session(app: &Router, cookie: &str) -> Result<Response, Box<dyn Error>> {
    Ok(app
        .clone()
        .oneshot(request("/api/v1/auth/session", Some(cookie)))
        .await?)
}

async fn operator_session(app: &Router, cookie: &str) -> Result<Value, Box<dyn Error>> {
    let response = session(app, cookie).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_private_response(&response);
    assert!(!response.headers().contains_key(header::SET_COOKIE));
    let payload: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4_096).await?)?;
    assert_eq!(payload.as_object().expect("session object").len(), 2);
    assert_eq!(payload["actor_id"], "actor-a");
    assert!(payload["expires_at_ms"].is_i64());
    Ok(payload)
}

async fn assert_unauthorized(response: Response, reason: &str) -> Result<(), Box<dyn Error>> {
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{reason}");
    assert_private_response(&response);
    assert!(
        !response.headers().contains_key(header::SET_COOKIE),
        "{reason}"
    );
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/problem+json",
        "{reason}"
    );
    let payload: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4_096).await?)?;
    assert_eq!(
        payload,
        json!({
            "type": "urn:fleetiq:problem:unauthorized",
            "title": "Authentication required",
            "status": 401,
        }),
        "{reason}"
    );
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn callbacks_follow_signing_key_rotation_and_check_issuer_and_audience(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed_identity(&pool).await?;
    let issuer = Fixture::start().await?;
    let config = issuer
        .config()
        .with_additional_ca_bundle(issuer.bundle(&issuer.pem))?;
    let app = configured_application_router(&pool, config).await?;

    let initial = PendingLogin::start(&app).await?;
    let initial_cookie = initial.finish(&app, &issuer, "initial-key-code").await?;
    operator_session(&app, &initial_cookie).await?;

    issuer.rotate_signing_key()?;
    let rotated = PendingLogin::start(&app).await?;
    let rotated_cookie = rotated.finish(&app, &issuer, "rotated-key-code").await?;
    assert_ne!(rotated_cookie, initial_cookie);
    operator_session(&app, &rotated_cookie).await?;

    for (code, issuer_claim, audience) in [
        ("wrong-issuer-code", "https://other.example", CLIENT_ID),
        (
            "wrong-audience-code",
            issuer.issuer.as_str(),
            "other-client",
        ),
    ] {
        let pending = PendingLogin::start(&app).await?;
        issuer.stage_token(code, issuer_claim, audience, &pending.nonce)?;
        let response = pending.callback(&app, code).await?;
        assert!(
            !issuer.has_pending_token(),
            "{code} must exchange its staged token"
        );
        assert_unauthorized(response, code).await?;
    }
    assert_eq!(issuer.token_requests(), 4);
    issuer.close().await?;
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn client_secret_rotation_preserves_sessions_and_uses_the_new_secret(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed_identity(&pool).await?;
    let issuer = Fixture::start().await?;
    let bundle = issuer.bundle(&issuer.pem);
    let config = issuer.config().with_additional_ca_bundle(bundle.clone())?;
    let app = configured_application_router(&pool, config).await?;
    let login = PendingLogin::start(&app).await?;
    let original_cookie = login.finish(&app, &issuer, "before-restart-code").await?;
    let original_session = operator_session(&app, &original_cookie).await?;
    let pending = PendingLogin::start(&app).await?;
    drop(app);

    let replacement = "rotated-client-value";
    issuer.rotate_client_secret(replacement);
    let rotated = BrowserIdentityConfig::from_values(
        ORIGIN,
        &issuer.issuer,
        CLIENT_ID,
        replacement,
        AUTHORITY,
    )?
    .with_additional_ca_bundle(bundle)?;
    let restarted = configured_application_router(&pool, rotated).await?;
    assert_eq!(
        operator_session(&restarted, &original_cookie).await?,
        original_session
    );

    let new_cookie = pending
        .finish(&restarted, &issuer, "after-restart-code")
        .await?;
    assert_ne!(new_cookie, original_cookie);
    operator_session(&restarted, &new_cookie).await?;
    assert_eq!(issuer.token_requests(), 2);
    issuer.close().await?;
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn changing_issuer_client_or_authority_rejects_bound_sessions_and_pending_callbacks(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed_identity(&pool).await?;
    let issuer = Fixture::start().await?;
    let replacement = Fixture::start().await?;
    let bundle = issuer.bundle(format!("{}\n{}", issuer.pem, replacement.pem));
    let original = issuer.config().with_additional_ca_bundle(bundle.clone())?;
    for (changed, configured_issuer, client_id, authority) in [
        ("issuer", replacement.issuer.as_str(), CLIENT_ID, AUTHORITY),
        (
            "client ID",
            issuer.issuer.as_str(),
            "other-client",
            AUTHORITY,
        ),
        (
            "authority",
            issuer.issuer.as_str(),
            CLIENT_ID,
            "other-authority",
        ),
    ] {
        let app = configured_application_router(&pool, original.clone()).await?;
        let login = PendingLogin::start(&app).await?;
        let cookie = login.finish(&app, &issuer, "original-session-code").await?;
        operator_session(&app, &cookie).await?;
        let pending = PendingLogin::start(&app).await?;
        drop(app);

        let changed_config = BrowserIdentityConfig::from_values(
            ORIGIN,
            configured_issuer,
            client_id,
            CLIENT_SECRET,
            authority,
        )?
        .with_additional_ca_bundle(bundle.clone())?;
        let restarted = configured_application_router(&pool, changed_config).await?;
        let requests_before = issuer.token_requests();
        assert_unauthorized(session(&restarted, &cookie).await?, changed).await?;
        assert_unauthorized(pending.callback(&restarted, "pending-code").await?, changed).await?;
        assert_eq!(issuer.token_requests(), requests_before, "{changed}");
        assert_eq!(replacement.token_requests(), 0, "{changed}");
    }
    issuer.close().await?;
    replacement.close().await?;
    Ok(())
}
