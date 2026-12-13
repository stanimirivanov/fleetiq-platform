//! Execute the asset catalogue requests used by the pinned `FleetIQ` UI.

use std::{env, fs::File, io::Read};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::*;

const OPERATION: &str = "/api/v1/tenants/{tenant_id}/assets";
const TENANT: &str = "tenant-a";
const PUBLISHED: &str = include_str!("../../../../../contracts/http/dist/openapi.json");
// fleetiq-ui d4c9b1af241ffeabb59b112ff318cf034066a70f, contracts/http/source.json.
const UI_PIN_MAX_BYTES: u64 = 1_048_576;
const UI_PIN_SHA256: &str = "da4bcd28f497adbbfd2ca10f6280cb233480190bc98ef54bd60211e3465d106d";

#[tokio::test]
#[ignore = "requires the read-only UI checkout snapshot at FLEETIQ_UI_CONTRACT"]
async fn asset_catalogue_matches_pinned_ui_contract() -> Result<(), Box<dyn Error>> {
    let path =
        env::var_os("FLEETIQ_UI_CONTRACT").ok_or("set FLEETIQ_UI_CONTRACT to the UI snapshot")?;
    let mut pinned = Vec::new();
    File::open(path)?
        .take(UI_PIN_MAX_BYTES + 1)
        .read_to_end(&mut pinned)?;
    if u64::try_from(pinned.len())? > UI_PIN_MAX_BYTES {
        return Err("the UI snapshot exceeds its size limit".into());
    }
    assert_eq!(
        crate::hex::encode(&Sha256::digest(&pinned)),
        UI_PIN_SHA256,
        "the UI snapshot must match the reviewed pin"
    );
    let contracts = [
        ("platform bundle", serde_json::from_str::<Value>(PUBLISHED)?),
        ("UI pin", serde_json::from_slice::<Value>(&pinned)?),
    ];
    let app = router_with_assets(
        Some(actor()),
        Ok(AccessDecision::Allow),
        vec![sample_asset(), sample_asset_with_id("asset-2")],
        Calls::default(),
    );
    let base = format!("/api/v1/tenants/{TENANT}/assets");

    let limit = 1_u8;
    let mut cursor: Option<String> = None;
    for (credential, expected, use_cursor) in [
        (Some(TOKEN), StatusCode::OK, false),
        (Some(TOKEN), StatusCode::OK, true),
        (None, StatusCode::UNAUTHORIZED, false),
    ] {
        let after = use_cursor.then(|| cursor.as_deref().expect("first page cursor"));
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("limit", &limit.to_string());
        if let Some(after) = after {
            query.append_pair("after", after);
        }
        let path = format!("{base}?{}", query.finish());
        let observed = app.clone().oneshot(request(&path, credential)).await?;
        assert_eq!(observed.status(), expected, "{path}");
        let media = observed.headers()[header::CONTENT_TYPE]
            .to_str()?
            .to_owned();
        let body: Value = serde_json::from_slice(&to_bytes(observed.into_body(), 4096).await?)?;
        for (name, spec) in &contracts {
            let operation = &spec["paths"][OPERATION]["get"];
            assert_eq!(operation["operationId"], "listAssets", "{name}");
            let parameters = operation["parameters"]
                .as_array()
                .expect("listAssets parameters");
            for (field, location, value) in [
                ("tenant_id", "path", Some(json!(TENANT))),
                ("limit", "query", Some(json!(limit))),
                ("after", "query", after.map(|value| json!(value))),
            ] {
                let parameter = parameters
                    .iter()
                    .map(|parameter| resolve(spec, parameter))
                    .find(|parameter| parameter["name"] == field && parameter["in"] == location)
                    .expect("catalogue parameter in its documented location");
                if let Some(value) = value {
                    assert!(
                        accepts(spec, &parameter["schema"], &value)?,
                        "{name}: {field}"
                    );
                } else {
                    assert_ne!(parameter["required"], true, "{name}: {field} is omitted");
                }
            }

            let response = resolve(spec, &operation["responses"][expected.as_str()]);
            assert!(
                accepts(spec, &response["content"][&media]["schema"], &body)?,
                "{name}: {path} response must satisfy its {expected} {media} schema"
            );
        }
        if expected == StatusCode::OK {
            assert_eq!(body["assets"].as_array().expect("assets").len(), 1);
            let expected_id = if use_cursor { "asset-2" } else { "asset-1" };
            assert_eq!(body["assets"][0]["id"], expected_id);
            assert_eq!(body["assets"][0]["tenant_id"], TENANT);
            if use_cursor {
                assert_eq!(body["next_after"], Value::Null);
            } else {
                cursor = body["next_after"].as_str().map(str::to_owned);
                assert_eq!(cursor.as_deref(), Some("asset-1"));
            }
        } else {
            assert_eq!(body["status"], 401);
        }
    }
    Ok(())
}

fn resolve<'a>(spec: &'a Value, component: &'a Value) -> &'a Value {
    component["$ref"].as_str().map_or(component, |reference| {
        let pointer = reference
            .strip_prefix('#')
            .expect("local bundled reference");
        spec.pointer(pointer).expect("resolvable bundled reference")
    })
}

fn accepts(spec: &Value, schema: &Value, value: &Value) -> Result<bool, Box<dyn Error>> {
    assert!(
        schema.is_object(),
        "documented component must have a schema"
    );
    let mut schema = schema.clone();
    schema["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
    schema["components"] = json!({"schemas": spec["components"]["schemas"]});
    Ok(jsonschema::validator_for(&schema)?.is_valid(value))
}
