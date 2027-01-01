//! Dedicated listener accepts only the pinned synthetic mTLS client.
use super::*;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair, KeyUsagePurpose};
use tokio_rustls::rustls::pki_types::PrivatePkcs8KeyDer;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn isolated_listener_requires_pinned_broker_certificate(pool: PgPool) {
    let native = setup(&pool).await;
    assert_eq!(
        native
            .oneshot(Request::post(ENDPOINT).body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let (profile, claims, status) = fixture();
    let binding = profile.verify(&claims, Some(&status), now()).unwrap();
    assert!(
        PostgresLoginRegistry::new(pool.clone())
            .register(&binding)
            .await
            .unwrap()
    );
    let reader = Reader::new(pool, profile, Synthetic(claims, status)).unwrap();
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let ca = CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap();
    let leaf = || {
        let key = KeyPair::generate().unwrap();
        let cert = CertificateParams::new(vec!["127.0.0.1".to_string()])
            .unwrap()
            .signed_by(&key, &ca)
            .unwrap();
        (cert, key)
    };
    let (server, key) = leaf();
    let (broker, broker_key) = leaf();
    let (stranger, stranger_key) = leaf();
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("https://{}", socket.local_addr().unwrap());
    let client = || {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(5))
            .add_root_certificate(reqwest::Certificate::from_der(ca.der()).unwrap())
    };
    let identify = |cert: &rcgen::Certificate, key: &KeyPair| {
        client()
            .identity(
                reqwest::Identity::from_pem(
                    format!("{}{}", cert.pem(), key.serialize_pem()).as_bytes(),
                )
                .unwrap(),
            )
            .build()
            .unwrap()
    };
    let task = tokio::spawn(reader.serve(
        socket,
        server.der().clone(),
        PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        ca.der().clone(),
        broker.der().clone(),
    ));
    let send = |client: reqwest::Client| {
        client
            .post(format!("{base}{ENDPOINT}"))
            .bearer_auth(CREDENTIAL)
            .header("content-type", "application/json")
            .body(request().to_string())
            .send()
    };
    assert!(send(client().build().unwrap()).await.is_err());
    assert!(send(identify(&stranger, &stranger_key)).await.is_err());
    let authenticated = identify(&broker, &broker_key);
    assert_eq!(
        send(authenticated.clone()).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        authenticated
            .get(format!("{base}{ROOT}/history"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    task.abort();
}
