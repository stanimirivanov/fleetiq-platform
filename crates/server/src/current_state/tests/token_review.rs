//! Exercise the configured process router with a real TLS peer and PostgreSQL policy.
use super::*;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair, KeyUsagePurpose};
use std::{fs, path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::{mpsc, watch},
    task::JoinSet,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{self, pki_types::PrivatePkcs8KeyDer},
};

const API_PATH: &str = "/apis/authentication.k8s.io/v1/tokenreviews";
const AUTHORITY: &str = "reviewed-cluster";
const AUDIENCE: &str = "fleetiq-fenced-observer";
const UID: &str = "2c919ee1-9e97-4f4a-a134-40f473340268";
const OBSERVER: &str = "synthetic.observer.credential";
const REVIEWER: &str = "synthetic.reviewer.credential";

struct ReviewPeer {
    origin: String,
    directory: PathBuf,
    task: tokio::task::JoinHandle<()>,
    requests: mpsc::UnboundedReceiver<(String, Value)>,
    reply: watch::Sender<Option<(StatusCode, String)>>,
}

impl ReviewPeer {
    async fn start() -> Self {
        Self::with_certificate_name("127.0.0.1").await
    }

    async fn with_certificate_name(name: &str) -> Self {
        let directory = std::env::temp_dir().join(format!(
            "fleetiq-token-review-{}-{:x}",
            std::process::id(),
            getrandom::u64().unwrap()
        ));
        fs::create_dir(&directory).unwrap();

        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let ca = CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap();
        let key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec![name.to_owned()])
            .unwrap()
            .signed_by(&key, &ca)
            .unwrap();
        let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .unwrap();
        fs::write(directory.join("ca.pem"), ca.pem()).unwrap();
        fs::write(directory.join("reviewer"), REVIEWER).unwrap();

        let acceptor = TlsAcceptor::from(Arc::new(tls));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("https://{}", listener.local_addr().unwrap());
        let (sent, requests) = mpsc::unbounded_channel();
        let (reply, current_reply) =
            watch::channel(Some((StatusCode::CREATED, accepted().to_string())));
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let (stream, _) = accepted.unwrap();
                        let acceptor = acceptor.clone();
                        let sent = sent.clone();
                        let mut current_reply = current_reply.clone();
                        connections.spawn(async move {
                            let Ok(stream) = acceptor.accept(stream).await else {
                                return;
                            };
                            let (reviewer, request, mut stream) = review_request(stream).await;
                            sent.send((reviewer, request)).unwrap();

                            let response = tokio::select! {
                                reply = current_reply.wait_for(Option::is_some) => reply.unwrap().clone(),
                                _ = stream.read_u8() => return,
                            };
                            let (status, body) = response.unwrap();
                            let reply = format!(
                                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            stream.write_all(reply.as_bytes()).await.unwrap();
                            stream.shutdown().await.unwrap();
                        });
                    }
                    Some(result) = connections.join_next() => result.unwrap(),
                }
            }
        });
        Self {
            origin,
            directory,
            task,
            requests,
            reply,
        }
    }

    fn config(&self) -> crate::ServerConfig {
        self.config_for_origin(&self.origin)
    }

    fn config_for_origin(&self, origin: &str) -> crate::ServerConfig {
        crate::ServerConfig::from_values("postgres://unused/unused", "127.0.0.1:0")
            .unwrap()
            .with_kubernetes_token_review(
                origin,
                self.directory.join("ca.pem"),
                self.directory.join("reviewer"),
                AUTHORITY,
                UID,
                AUDIENCE,
            )
            .unwrap()
    }

    fn send_json(&self, response: &Value) {
        self.reply
            .send_replace(Some((StatusCode::CREATED, response.to_string())));
    }

    fn assert_reviewed(&mut self, reviewer: &str) {
        let (actual_reviewer, request) = self.requests.try_recv().expect("fresh review request");
        assert_eq!(actual_reviewer, format!("Bearer {reviewer}"));
        assert_eq!(
            request,
            json!({
                "kind": "TokenReview",
                "apiVersion": "authentication.k8s.io/v1",
                "spec": {"token": OBSERVER, "audiences": [AUDIENCE]}
            })
        );
    }
}

impl Drop for ReviewPeer {
    fn drop(&mut self) {
        self.task.abort();
        fs::remove_dir_all(&self.directory).expect("remove owned TokenReview fixture");
    }
}

type TlsStream = tokio_rustls::server::TlsStream<tokio::net::TcpStream>;

async fn review_request(stream: TlsStream) -> (String, Value, TlsStream) {
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    stream.read_line(&mut line).await.unwrap();
    assert_eq!(line, format!("POST {API_PATH} HTTP/1.1\r\n"));

    let mut reviewer = None;
    let mut length = None;
    loop {
        line.clear();
        let bytes = stream.read_line(&mut line).await.unwrap();
        assert_ne!(bytes, 0, "peer closed without completing headers");
        if line == "\r\n" {
            break;
        }
        let (header, value) = line.split_once(':').unwrap();
        match header.to_ascii_lowercase().as_str() {
            "authorization" => reviewer = Some(value.trim().to_owned()),
            "content-length" => length = Some(value.trim().parse::<usize>().unwrap()),
            _ => {}
        }
    }

    let mut body = vec![0; length.expect("bounded request has Content-Length")];
    stream.read_exact(&mut body).await.unwrap();
    (
        reviewer.expect("reviewer authenticates separately"),
        serde_json::from_slice(&body).unwrap(),
        stream.into_inner(),
    )
}

fn accepted() -> Value {
    json!({
        "kind": "TokenReview",
        "apiVersion": "authentication.k8s.io/v1",
        "status": {
            "authenticated": true,
            "user": {"username": "system:serviceaccount:demo:observer", "uid": UID},
            "audiences": [AUDIENCE]
        }
    })
}

async fn process_router(pool: &PgPool, peer: &ReviewPeer) -> Router {
    sqlx::raw_sql(include_str!(
        "../../../../postgres/tests/property_history/topology.sql"
    ))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        r"
        INSERT INTO identity.external_actor_identities (
            authority_id,
            subject,
            actor_id)
        VALUES (
            $1,
            $2,
            'operator-a')
        ",
        AUTHORITY,
        UID
    )
    .execute(pool)
    .await
    .unwrap();
    crate::application_router(pool.clone(), &peer.config())
        .await
        .unwrap()
}

async fn get(app: &Router, path: &str, authorization: &[&str]) -> (StatusCode, Value) {
    let mut request = Request::get(path);
    for &authorization in authorization {
        request = request.header("authorization", authorization);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let status = response.status();
    let (content_type, body_limit) = if status == StatusCode::OK {
        ("application/json", 262_144)
    } else {
        ("application/problem+json", 256)
    };
    assert_eq!(response.headers()["content-type"], content_type);
    if status == StatusCode::UNAUTHORIZED {
        assert_eq!(
            response.headers()["www-authenticate"],
            "Bearer realm=\"FleetIQ\""
        );
    } else {
        assert!(response.headers().get("www-authenticate").is_none());
    }
    let body = to_bytes(response.into_body(), body_limit).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

async fn observer_get(app: &Router) -> (StatusCode, Value) {
    get(app, ROOT, &[&format!("Bearer {OBSERVER}")]).await
}

fn assert_scoped_snapshot((status, body): (StatusCode, Value)) {
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["pending"], false);
    assert_eq!(body["revision"], "1");
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    let change = &body["items"][0]["change"];
    assert_eq!(change["tenant_id"], "tenant-a");
    assert_eq!(change["asset_id"], "asset-a");
    assert_eq!(change["property_id"], "electrical.voltage");
    assert_eq!(change["property_version"], 1);
    assert_eq!(
        change["value"],
        json!({"kind": "integer", "value": "9223372036854775807"})
    );
}

fn assert_review_unauthorized((status, body): (StatusCode, Value)) {
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body,
        json!({
            "type": "urn:fleetiq:problem:unauthorized",
            "title": "Authentication required",
            "status": 401
        })
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn fenced_observer_returns_scoped_state_only_after_an_accepted_review(pool: PgPool) {
    let mut peer = ReviewPeer::start().await;
    let app = process_router(&pool, &peer).await;
    PostgresCurrentStateRepository::new(pool.clone())
        .tick()
        .await
        .unwrap();

    assert_scoped_snapshot(observer_get(&app).await);
    peer.assert_reviewed(REVIEWER);

    let mut rejected = accepted();
    rejected["status"]["authenticated"] = json!(false);
    peer.send_json(&rejected);
    assert_review_unauthorized(observer_get(&app).await);
    peer.assert_reviewed(REVIEWER);

    let mut mismatched = accepted();
    mismatched["status"]["audiences"] = json!(["different-audience"]);
    peer.send_json(&mismatched);
    assert_review_unauthorized(observer_get(&app).await);
    peer.assert_reviewed(REVIEWER);

    peer.reply.send_replace(Some((
        StatusCode::SERVICE_UNAVAILABLE,
        accepted().to_string(),
    )));
    let (status, body) = observer_get(&app).await;
    assert_safe_review_error(status, &body);
    peer.assert_reviewed(REVIEWER);

    peer.send_json(&accepted());
    assert_scoped_snapshot(observer_get(&app).await);
    peer.assert_reviewed(REVIEWER);

    let other_version = ROOT.replace("versions/1", "versions/2");
    let (status, body) = get(&app, &other_version, &[&format!("Bearer {OBSERVER}")]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({
            "type": "urn:fleetiq:problem:not-found",
            "title": "Resource not found",
            "status": 404
        })
    );
    peer.assert_reviewed(REVIEWER);

    let unrelated = app
        .oneshot(
            Request::get("/api/v1/tenants/tenant-a/assets/asset-a")
                .header("authorization", format!("Bearer {OBSERVER}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unrelated.status(), StatusCode::NOT_FOUND);
    assert!(peer.requests.try_recv().is_err());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn invalid_observer_authorization_is_rejected_before_review(pool: PgPool) {
    let mut peer = ReviewPeer::start().await;
    let app = process_router(&pool, &peer).await;
    let oversized = format!("Bearer {}", "x".repeat(8193));
    for headers in [
        [].as_slice(),
        &["Basic content"],
        &["Bearer two parts"],
        &[oversized.as_str()],
        &["Bearer first", "Bearer second"],
    ] {
        let (status, body) = get(&app, ROOT, headers).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["type"], "urn:fleetiq:problem:unauthorized");
    }
    assert!(peer.requests.try_recv().is_err());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn fresh_reviews_check_the_current_identity_and_projected_reviewer(pool: PgPool) {
    let mut peer = ReviewPeer::start().await;
    let app = process_router(&pool, &peer).await;
    assert_eq!(observer_get(&app).await.0, StatusCode::OK);
    peer.assert_reviewed(REVIEWER);

    let replacement = "replacement.synthetic.reviewer";
    let next = peer.directory.join("next-reviewer");
    fs::write(&next, format!("{replacement}\n")).unwrap();
    fs::rename(next, peer.directory.join("reviewer")).unwrap();
    assert_eq!(observer_get(&app).await.0, StatusCode::OK);
    peer.assert_reviewed(replacement);

    for (field, value) in [
        ("/status/audiences", json!(["different-audience"])),
        (
            "/status/user/uid",
            json!("2c919ee1-9e97-4f4a-a134-40f473340269"),
        ),
        ("/status/user/username", json!("system:admin")),
    ] {
        let mut response = accepted();
        *response.pointer_mut(field).unwrap() = value;
        peer.send_json(&response);
        assert_eq!(observer_get(&app).await.0, StatusCode::UNAUTHORIZED);
        peer.assert_reviewed(replacement);
    }

    let mut response = accepted();
    response["status"] = json!({"user": {}, "error": format!("Rejected {OBSERVER}")});
    peer.send_json(&response);
    let (status, body) = observer_get(&app).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["type"], "urn:fleetiq:problem:unauthorized");
    assert!(!body.to_string().contains(OBSERVER));
    peer.assert_reviewed(replacement);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn reviewed_credentials_require_current_actor_mapping_and_tenant_grant(pool: PgPool) {
    let mut peer = ReviewPeer::start().await;
    let app = process_router(&pool, &peer).await;
    assert_eq!(observer_get(&app).await.0, StatusCode::OK);
    peer.assert_reviewed(REVIEWER);

    for (sql, status) in [
        (
            indoc::indoc! { r"
                DELETE FROM identity.tenant_action_grants
                WHERE tenant_id = 'tenant-a'
                    AND actor_id = 'operator-a'
                    AND action = 'telemetry.read'
                " },
            StatusCode::FORBIDDEN,
        ),
        (
            "UPDATE identity.actors SET is_active = FALSE WHERE actor_id = 'operator-a'",
            StatusCode::UNAUTHORIZED,
        ),
        (
            indoc::indoc! { r"
                UPDATE
                    identity.actors
                SET is_active = TRUE
                WHERE actor_id = 'operator-a';

                DELETE FROM identity.external_actor_identities
                WHERE authority_id = 'reviewed-cluster'
                " },
            StatusCode::UNAUTHORIZED,
        ),
    ] {
        sqlx::raw_sql(sql)
            // The review status must reflect the completed database change.
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(observer_get(&app).await.0, status);
        peer.assert_reviewed(REVIEWER);
    }
}

fn assert_safe_review_error(status: StatusCode, body: &Value) {
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        *body,
        json!({
            "type": "urn:fleetiq:problem:internal-error",
            "title": "Internal server error",
            "status": 500
        })
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn malformed_reviews_and_reviewer_api_denials_return_safe_errors(pool: PgPool) {
    let mut peer = ReviewPeer::start().await;
    let app = process_router(&pool, &peer).await;
    let mut incomplete = accepted();
    incomplete["status"]["user"] = json!({"uid": UID});
    for (api_status, body) in [
        (StatusCode::CREATED, format!("{{broken {OBSERVER}")),
        (StatusCode::CREATED, incomplete.to_string()),
        (StatusCode::CREATED, "x".repeat(65_537)),
        (StatusCode::UNAUTHORIZED, format!("Denied {REVIEWER}")),
        (StatusCode::FORBIDDEN, format!("Denied {REVIEWER}")),
    ] {
        peer.reply.send_replace(Some((api_status, body)));
        let (status, body) = observer_get(&app).await;
        assert_safe_review_error(status, &body);
        peer.assert_reviewed(REVIEWER);
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn tls_mismatch_never_releases_either_credential(pool: PgPool) {
    let mut untrusted_peer = ReviewPeer::start().await;
    let mut wrong_name_peer = ReviewPeer::with_certificate_name("wrong-name.invalid").await;
    for config in [
        wrong_name_peer.config_for_origin(&untrusted_peer.origin),
        wrong_name_peer.config(),
    ] {
        let app = crate::application_router(pool.clone(), &config)
            .await
            .unwrap();
        let (status, body) = observer_get(&app).await;
        assert_safe_review_error(status, &body);
    }
    assert!(untrusted_peer.requests.try_recv().is_err());
    assert!(wrong_name_peer.requests.try_recv().is_err());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn stalled_token_review_finishes_inside_the_read_budget(pool: PgPool) {
    let mut peer = ReviewPeer::start().await;
    let app = process_router(&pool, &peer).await;
    peer.reply.send_replace(None);
    let request = tokio::spawn(async move { observer_get(&app).await });
    tokio::time::timeout(Duration::from_secs(5), peer.requests.recv())
        .await
        .expect("TLS peer receives the review before the deadline")
        .expect("TLS peer remains available");
    // Advance the deadline only after the real TLS peer has the request.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(4)).await;
    let (status, body) = tokio::time::timeout(Duration::from_secs(1), request)
        .await
        .expect("review deadline elapses inside the read budget")
        .unwrap();
    tokio::time::resume();
    assert_safe_review_error(status, &body);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn saturated_token_reviews_reject_excess_work_and_recover(pool: PgPool) {
    let mut peer = ReviewPeer::start().await;
    let app = process_router(&pool, &peer).await;
    peer.reply.send_replace(None);
    let mut pending = JoinSet::new();
    for _ in 0..8 {
        let app = app.clone();
        pending.spawn(async move { observer_get(&app).await });
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        for _ in 0..8 {
            peer.requests
                .recv()
                .await
                .expect("TLS peer receives each review");
        }
    })
    .await
    .expect("all eight review slots are occupied");

    let (status, body) = tokio::select! {
        _ = peer.requests.recv() => panic!("a saturated GET reached the TLS peer"),
        result = observer_get(&app) => result,
    };
    assert_safe_review_error(status, &body);

    peer.send_json(&accepted());
    while let Some(result) = pending.join_next().await {
        assert_eq!(result.unwrap().0, StatusCode::OK);
    }
    assert_eq!(observer_get(&app).await.0, StatusCode::OK);
    peer.assert_reviewed(REVIEWER);
}
