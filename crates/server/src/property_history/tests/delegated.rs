//! Same PostgreSQL lineage and native adapter, exercised under independent credentials.
mod refusal;
mod tls;
use super::{ROOT, response, setup};
use crate::delegated_history::{Authority, Evidence, Reader};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use fleetiq_access::delegation::{Claims, LoginRegistry, Profile, Status};
use fleetiq_domain::{ExternalIdentity, ExternalIdentitySubject, IdentityAuthorityId, TenantId};
use fleetiq_postgres::PostgresLoginRegistry;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::time::{SystemTime, UNIX_EPOCH};
use tower::ServiceExt;

const ENDPOINT: &str = "/private/v1/history";
const CREDENTIAL: &str = "synthetic-delegation";
fn now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}
fn request() -> Value {
    json!({"tenant_id":"tenant-a","asset_id":"asset-a","property_id":"electrical.voltage","version":1,"start_at_ms":"0","end_at_ms":"3000","limit":1})
}
fn fixture() -> (Profile, Claims, Status) {
    let identity = ExternalIdentity::new(
        IdentityAuthorityId::new("workload").unwrap(),
        ExternalIdentitySubject::new("operator").unwrap(),
    );
    let issued_ms = now() - 1000;
    let claims = Claims {
        issuer: "https://synthetic.invalid".into(),
        client: "fleetiq-grafana-broker-pilot-01".into(),
        audiences: vec!["urn:fleetiq:delegated-history:pilot-01".into()],
        scope: "fleetiq.history.read".into(),
        identity: identity.clone(),
        session: [1; 32],
        issuance: [2; 32],
        issued_ms,
        expires_ms: issued_ms + 300_000,
    };
    let profile = Profile {
        issuer: claims.issuer.clone(),
        authority: identity.authority_id().clone(),
        trust: [7; 32],
    };
    let status = Status {
        identity,
        session: claims.session,
        issuance: claims.issuance,
        eligible: true,
        revision: 1,
        authority_instance: [3; 32],
        observed_ms: now(),
    };
    (profile, claims, status)
}
struct Synthetic(Claims, Status);
impl Authority for Synthetic {
    fn verify(
        &self,
        token: &str,
        tenant: &TenantId,
    ) -> impl Future<Output = Option<Evidence>> + Send {
        std::future::ready((token == CREDENTIAL).then(|| Evidence {
            claims: self.0.clone(),
            status: self.1.clone(),
            enrolled: tenant.clone(),
        }))
    }
}

async fn read(app: &Router, body: Value) -> (StatusCode, Value) {
    let request = Request::post(ENDPOINT)
        .header("Authorization", format!("Bearer {CREDENTIAL}"))
        .header("Content-Type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let result = app.clone().oneshot(request).await.unwrap();
    let status = result.status();
    assert_eq!(result.headers()["cache-control"], "no-store");
    let bytes = to_bytes(result.into_body(), 1_048_576).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn delegated_requires_registration_and_matches_native_history(pool: PgPool) {
    let native = setup(&pool).await;
    let (profile, claims, status) = fixture();
    let registry = PostgresLoginRegistry::new(pool.clone());
    let binding = profile.verify(&claims, Some(&status), now()).unwrap();
    let app = Reader::new(
        pool.clone(),
        fixture().0,
        Synthetic(claims.clone(), status.clone()),
    )
    .unwrap()
    .router();
    assert_eq!(read(&app, request()).await.0, StatusCode::FORBIDDEN);
    assert!(registry.register(&binding).await.unwrap());
    let (_, expected) = response(
        &native,
        &format!("{ROOT}/history?start_at_ms=0&end_at_ms=3000&limit=1"),
    )
    .await;
    let (code, page) = read(&app, request()).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(page["changes"], expected["changes"]);
    assert_eq!(page["truncated"], true);
    let mut second = request();
    second["after"] = page["next_after"].clone();
    let (code, last) = read(&app, second).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(last["changes"][0]["event_at_ms"], "2000");
    assert_eq!(last["truncated"], false);
    assert!(last["next_after"].is_null());
}
async fn provision(pool: &PgPool) -> (Profile, Claims, Status) {
    let _native = setup(pool).await;
    let (profile, claims, status) = fixture();
    let binding = profile.verify(&claims, Some(&status), now()).unwrap();
    assert!(
        PostgresLoginRegistry::new(pool.clone())
            .register(&binding)
            .await
            .unwrap()
    );
    (profile, claims, status)
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn continuation_checks_scope_limits_enrollment_and_grant(pool: PgPool) {
    let (profile, claims, status) = provision(&pool).await;
    let app = Reader::new(
        pool.clone(),
        profile,
        Synthetic(claims.clone(), status.clone()),
    )
    .unwrap()
    .router();
    let (_, page) = read(&app, request()).await;
    let mut next = request();
    next["after"] = page["next_after"].clone();
    for (key, value) in [
        ("asset_id", json!("asset-b")),
        ("property_id", json!("switch.state")),
        ("version", json!(2)),
        ("limit", json!(2)),
        ("start_at_ms", json!("1")),
        ("end_at_ms", json!("3001")),
        (
            "after",
            json!(format!("{}0", next["after"].as_str().unwrap())),
        ),
    ] {
        let mut changed = next.clone();
        changed[key] = value;
        assert_eq!(
            read(&app, changed).await.0,
            StatusCode::BAD_REQUEST,
            "{key}"
        );
    }
    let mut other = next.clone();
    other["tenant_id"] = json!("tenant-b");
    assert_eq!(read(&app, other.clone()).await.0, StatusCode::FORBIDDEN);
    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO identity.tenant_action_grants (
            tenant_id,
            actor_id,
            action)
        VALUES (
            'tenant-b',
            'operator-a',
            'telemetry.read')
    " })
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(read(&app, other).await.0, StatusCode::BAD_REQUEST);
    for (field, v) in [
        ("limit", json!(101)),
        ("limit", json!(0)),
        ("end_at_ms", json!("604800001")),
        ("tenant", json!("tenant-b")),
        ("start_at_ms", json!("00")),
    ] {
        let mut invalid = request();
        invalid[field] = v;
        assert_eq!(read(&app, invalid).await.0, StatusCode::BAD_REQUEST);
    }
    PostgresLoginRegistry::new(pool)
        .close(&claims.issuance)
        .await
        .unwrap();
    assert_eq!(read(&app, next).await.0, StatusCode::FORBIDDEN);
}

struct BarrierAuthority {
    synthetic: Synthetic,
    count: std::sync::atomic::AtomicUsize,
    entered: std::sync::Arc<tokio::sync::Notify>,
    resume: std::sync::Arc<tokio::sync::Notify>,
}
impl Authority for BarrierAuthority {
    async fn verify(&self, token: &str, tenant: &TenantId) -> Option<Evidence> {
        if self.count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            self.entered.notify_one();
            self.resume.notified().await;
        }
        self.synthetic.verify(token, tenant).await
    }
}
async fn paused(
    pool: &PgPool,
) -> (
    tokio::task::JoinHandle<(StatusCode, Value)>,
    std::sync::Arc<tokio::sync::Notify>,
) {
    let (profile, claims, status) = provision(pool).await;
    let resume = std::sync::Arc::new(tokio::sync::Notify::new());
    let entered = std::sync::Arc::new(tokio::sync::Notify::new());
    let app = Reader::new(
        pool.clone(),
        profile,
        BarrierAuthority {
            synthetic: Synthetic(claims, status),
            count: 0.into(),
            resume: resume.clone(),
            entered: entered.clone(),
        },
    )
    .unwrap()
    .router();
    let task = tokio::spawn(async move { read(&app, request()).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    (task, resume)
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn losing_grant_before_release_withholds_entire_page(pool: PgPool) {
    let (task, resume) = paused(&pool).await;
    sqlx::raw_sql(indoc::indoc! { r"
        DELETE FROM identity.tenant_action_grants
        WHERE action = 'telemetry.read'
    " })
    .execute(&pool)
    .await
    .unwrap();
    resume.notify_one();
    let (status, problem) = task.await.unwrap();
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(problem.get("changes").is_none());
    assert!(!problem.to_string().contains("9223372036854775807"));
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn cancelling_buffered_page_cannot_deliver_a_late_result(pool: PgPool) {
    let (task, resume) = paused(&pool).await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    resume.notify_one();
}
