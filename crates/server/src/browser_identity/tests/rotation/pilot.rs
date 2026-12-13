//! Fixed browser administration workflow with opt-in Schemathesis validation.

use std::{process::Stdio, time::Duration};

use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

use super::*;

const TENANTS: &str = "/api/v1/admin/tenants";

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
#[ignore = "isolated pilot requires uv and the cached script environment"]
async fn schemathesis_admin_pilot(pool: PgPool) -> Result<(), Box<dyn Error>> {
    let started = std::time::Instant::now();
    fleetiq_identity::PlatformBootstrapService::new(
        fleetiq_postgres::PostgresPlatformBootstrap::new(pool.clone()),
    )
    .bootstrap(&fleetiq_identity::PlatformBootstrapRequest::new(
        ActorId::new("actor-a")?,
        identity(),
        UnixTimeMillis::new(100),
    ))
    .await?;
    let issuer = Fixture::start().await?;
    let config = issuer
        .config()
        .with_additional_ca_bundle(issuer.bundle(&issuer.pem))?;
    let origin = config.public_origin().to_owned();
    let app = configured_application_router(&pool, config).await?;
    let login = PendingLogin::start(&app).await?;
    let cookie = login.finish(&app, &issuer, "pilot-code").await?;
    operator_session(&app, &cookie).await?;

    let provision = json!({
        "provisioning_id": "pilot-provisioning",
        "tenant_id": "pilot-tenant",
        "initial_administrator_actor_id": "actor-a",
    });
    let mutation = Request::post(TENANTS)
        .header(header::COOKIE, &cookie)
        .header(header::ORIGIN, origin)
        .header("x-fleetiq-csrf", "1")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(provision.to_string()))?;
    let mutation = capture(app.clone().oneshot(mutation).await?, StatusCode::CREATED).await?;
    assert_eq!(mutation["body"]["outcome"], "provisioned");

    let catalogue = capture(
        app.oneshot(request(TENANTS, Some(&cookie))).await?,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(
        catalogue["body"],
        json!({"tenants": [{"tenant_id": "pilot-tenant", "state": "active"}], "next_after": null})
    );
    issuer.close().await?;

    check_schemas(&json!({
        "provision_request": provision,
        "provision_response": mutation,
        "catalogue_response": catalogue,
    }))
    .await?;
    println!(
        "OIDC login 303, callback 303, session 200, provision 201, catalogue 200 ({:.3}s)",
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

async fn capture(response: Response, expected: StatusCode) -> Result<Value, Box<dyn Error>> {
    assert_eq!(response.status(), expected);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let content_type = response.headers()[header::CONTENT_TYPE]
        .to_str()?
        .to_owned();
    let bytes = to_bytes(response.into_body(), 4096).await?;
    Ok(json!({
        "status": expected.as_u16(),
        "content_type": content_type,
        "body": serde_json::from_slice::<Value>(&bytes)?,
    }))
}

async fn check_schemas(capture: &Value) -> Result<(), Box<dyn Error>> {
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/schemathesis-pilot.py"
    );
    let mut validator = Command::new("uv")
        .args(["run", "--offline", "--script", script])
        .env_remove("DATABASE_URL")
        .stdin(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    {
        let mut input = validator
            .stdin
            .take()
            .ok_or("validator stdin unavailable")?;
        input.write_all(&serde_json::to_vec(capture)?).await?;
    }
    let status = timeout(Duration::from_secs(30), validator.wait()).await??;
    assert!(status.success(), "local schema validator failed: {status}");
    Ok(())
}
