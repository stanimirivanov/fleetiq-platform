//! Fixed browser administration workflow with opt-in Schemathesis validation.

use std::{
    collections::BTreeSet,
    env, io,
    process::Stdio,
    time::{Duration, Instant},
};

use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

use super::*;

const TENANTS: &str = "/api/v1/admin/tenants";

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
#[ignore = "isolated pilot requires uv and the cached script environment"]
async fn schemathesis_admin_pilot(pool: PgPool) -> Result<(), Box<dyn Error>> {
    let started = Instant::now();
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

    let mut invalid_identifier = provision.clone();
    invalid_identifier["tenant_id"] = json!(" leading-space");
    let mut bom_identifier = provision.clone();
    bom_identifier["tenant_id"] = json!("\u{feff}tenant");
    let mut invalid_outcome = mutation.clone();
    invalid_outcome["body"]["outcome"] = json!("unknown");
    let mut invalid_state = catalogue.clone();
    invalid_state["body"]["tenants"][0]["state"] = json!("unknown");
    let mut missing_cursor = catalogue.clone();
    missing_cursor["body"]
        .as_object_mut()
        .ok_or("expected catalogue object")?
        .remove("next_after")
        .ok_or("expected next_after")?;

    let cases = json!({
        "provision_request": provision,
        "provision_response": mutation,
        "catalogue_response": catalogue,
        "invalid_identifier": invalid_identifier,
        "bom_identifier": bom_identifier,
        "invalid_outcome": invalid_outcome,
        "invalid_state": invalid_state,
        "missing_cursor": missing_cursor,
    });
    let rust = Instant::now();
    check_rust(&cases)?;
    println!("Rust bundle load and checks: {:?}", rust.elapsed());
    let python = Instant::now();
    check_schemathesis(&cases).await?;
    println!(
        "Schemathesis including uv, Python and IPC: {:?}",
        python.elapsed()
    );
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
    assert_eq!(content_type, "application/json");
    let bytes = to_bytes(response.into_body(), 4096).await?;
    Ok(json!({
        "status": expected.as_u16(),
        "content_type": content_type,
        "body": serde_json::from_slice::<Value>(&bytes)?,
    }))
}

fn operation_schema(
    operation: &str,
    bundle: &Value,
    message: &Value,
) -> Result<jsonschema::Validator, Box<dyn Error>> {
    // OpenAPI response references wrap the media map. Keep the bundle root
    // available for the schema's own references, including nested array items.
    let message = if let Some(reference) = message["$ref"].as_str() {
        bundle
            .pointer(
                reference
                    .strip_prefix('#')
                    .ok_or_else(|| format!("{operation}: expected local reference"))?,
            )
            .ok_or_else(|| format!("{operation}: unresolved message reference"))?
    } else {
        message
    };
    let schema = message["content"]["application/json"]
        .get("schema")
        .ok_or_else(|| format!("{operation}: missing JSON schema"))?;
    jsonschema::validator_for(&json!({"components": bundle["components"], "allOf": [schema]}))
        .map_err(|error| {
            format!(
                "{operation}: could not compile schema at #{}",
                error.schema_path()
            )
            .into()
        })
}

fn check_rust(cases: &Value) -> Result<(), Box<dyn Error>> {
    let started = Instant::now();
    let bundle: Value = serde_json::from_slice(&std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../contracts/http/dist/openapi.json"
    ))?)?;
    let path = &bundle["paths"][TENANTS];
    let request = operation_schema("POST request", &bundle, &path["post"]["requestBody"])?;
    let provision = operation_schema("POST 201", &bundle, &path["post"]["responses"]["201"])?;
    let catalogue = operation_schema("GET 200", &bundle, &path["get"]["responses"]["200"])?;
    let checking = Instant::now();
    let mut unchecked: BTreeSet<_> = cases
        .as_object()
        .ok_or("expected pilot cases")?
        .keys()
        .map(String::as_str)
        .collect();
    for (name, validator, status, expected) in [
        ("provision_request", &request, None, true),
        ("invalid_identifier", &request, None, false),
        ("bom_identifier", &request, None, false),
        ("provision_response", &provision, Some(201), true),
        ("invalid_outcome", &provision, Some(201), false),
        ("catalogue_response", &catalogue, Some(200), true),
        ("invalid_state", &catalogue, Some(200), false),
        ("missing_cursor", &catalogue, Some(200), false),
    ] {
        if !unchecked.remove(name) {
            return Err(format!("missing or duplicate Rust pilot case {name}").into());
        }
        let saved = &cases[name];
        let body = if let Some(status) = status {
            assert!(saved["status"] == status, "Rust {name} status");
            assert!(
                saved["content_type"] == "application/json",
                "Rust {name} media type"
            );
            saved.get("body").ok_or("missing response body")?
        } else {
            saved
        };
        let result = validator.validate(body);
        if let Err(error) = &result {
            println!(
                "Rust {name} rejected at #{} (#{})",
                error.instance_path(),
                error.schema_path()
            );
        }
        assert_eq!(result.is_ok(), expected, "Rust {name} validity");
    }
    if !unchecked.is_empty() {
        return Err("unexpected Rust pilot case".into());
    }
    println!(
        "Rust bundle and schema setup: {:?}, case checks: {:?}",
        checking - started,
        checking.elapsed()
    );
    Ok(())
}

async fn check_schemathesis(capture: &Value) -> Result<(), Box<dyn Error>> {
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/schemathesis-pilot.py"
    );
    let payload = serde_json::to_vec(capture)?;
    let environment = ["PATH", "HOME", "XDG_CACHE_HOME", "UV_CACHE_DIR"]
        .into_iter()
        .filter_map(|name| env::var_os(name).map(|value| (name, value)));
    let mut validator = Command::new("uv")
        .args([
            "run",
            "--offline",
            "--locked",
            "--no-config",
            "--script",
            script,
        ])
        .env_clear()
        .envs(environment)
        .stdin(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()?;
    let group = format!("-{}", validator.id().ok_or("validator PID unavailable")?);
    let result = timeout(Duration::from_secs(30), async {
        let mut input = validator
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("validator stdin unavailable"))?;
        input.write_all(&payload).await?;
        drop(input);
        validator.wait().await
    })
    .await;
    let status = match result {
        Ok(Ok(status)) => status,
        failed => {
            // uv supervises Python. End both processes before leaving the test.
            let group_status = Command::new("kill")
                .args(["-KILL", "--", &group])
                .env_clear()
                .envs(env::var_os("PATH").map(|path| ("PATH", path)))
                .stderr(Stdio::null())
                .status()
                .await;
            validator.kill().await?;
            if !group_status?.success() {
                return Err("could not end the local validator process group".into());
            }
            failed.map_err(|_| "local schema validator exceeded 30 seconds")??
        }
    };
    assert!(status.success(), "local schema validator failed: {status}");
    Ok(())
}
