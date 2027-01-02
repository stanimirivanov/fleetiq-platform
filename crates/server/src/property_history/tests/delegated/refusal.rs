//! Failure cases for private enrollment and interactive credentials.
use super::*;

struct WrongEnrollment(Synthetic);
impl Authority for WrongEnrollment {
    async fn verify(&self, token: &str, _: &TenantId) -> Option<Evidence> {
        self.0
            .verify(token, &TenantId::new("tenant-b").unwrap())
            .await
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn missing_or_stale_status_and_wrong_enrollment_never_authorize(pool: PgPool) {
    let (profile, claims, status) = provision(&pool).await;
    let wrong = Reader::new(
        pool.clone(),
        profile,
        WrongEnrollment(Synthetic(claims.clone(), status.clone())),
    )
    .unwrap()
    .router();
    assert_eq!(read(&wrong, request()).await.0, StatusCode::FORBIDDEN);
    let mut stale = status.clone();
    stale.observed_ms = now() - 30_000;
    let mut lost = status.clone();
    lost.eligible = false;
    for invalid in [stale, lost] {
        let app = Reader::new(
            pool.clone(),
            fixture().0,
            Synthetic(claims.clone(), invalid),
        )
        .unwrap()
        .router();
        assert_eq!(read(&app, request()).await.0, StatusCode::FORBIDDEN);
    }
    let app = Reader::new(pool, fixture().0, Synthetic(claims, status))
        .unwrap()
        .router();
    for (key, value) in [
        ("origin", "https://example.invalid"),
        ("cookie", "session=synthetic"),
        ("authorization", "Bearer duplicate"),
    ] {
        let request = Request::post(ENDPOINT)
            .header("Authorization", format!("Bearer {CREDENTIAL}"))
            .header(key, value)
            .header("Content-Type", "application/json")
            .body(Body::from(request().to_string()))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(request).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let oversized = Request::post(ENDPOINT)
        .header("Authorization", format!("Bearer {CREDENTIAL}"))
        .header("Content-Type", "application/json")
        .body(Body::from(" ".repeat(16_385)))
        .unwrap();
    assert_eq!(
        app.oneshot(oversized).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
}
