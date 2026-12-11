//! PostgreSQL behavioral tests for single-use browser login and session evidence.

#![cfg(test)]

use std::error::Error;

use fleetiq_domain::{
    ActorId, ExternalIdentity, ExternalIdentitySubject, IdentityAuthorityId, UnixTimeMillis,
};
use fleetiq_postgres::{
    BrowserLoginAttempt, BrowserLoginAttemptInput, BrowserSession, BrowserSessionInput,
    PostgresBrowserIdentityRepository, PostgresRepositoryError,
};
use sqlx::PgPool;

const PKCE_VERIFIER: &str = "test_verifier_AZaz09-._~_test_verifier_AZaz09-._~";
const NONCE: &str = "sample_oidc_nonce_123456";
const AUTHORITY: &str = "workforce-oidc";
const SUBJECT: &str = " Subject-A/Ä ";

#[test]
fn login_attempt_rejects_malformed_digests_during_construction() {
    for (state, provider, browser) in [
        (digest('A'), digest('d'), digest('b')),
        (digest('a'), digest('g'), digest('b')),
        (digest('a'), digest('d'), "b".repeat(63)),
    ] {
        let input = BrowserLoginAttemptInput {
            state_digest: state.clone(),
            provider_digest: provider.clone(),
            browser_digest: browser.clone(),
            pkce_verifier: PKCE_VERIFIER.to_owned(),
            nonce: NONCE.to_owned(),
            expires_at: instant(2_000),
        };
        let input_debug = format!("{input:?}");
        let error = BrowserLoginAttempt::try_new(input).unwrap_err();
        let diagnostics = format!("{input_debug} {error:?} {error}");
        for private in [
            state.as_str(),
            provider.as_str(),
            browser.as_str(),
            PKCE_VERIFIER,
            NONCE,
        ] {
            assert!(!diagnostics.contains(private));
        }
    }
}

#[test]
fn login_attempt_rejects_invalid_verifier_nonce_and_expiry() {
    let verifier = "AZaz09-._~".repeat(5);
    let nonce = "AZaz09_-".repeat(2);
    for (verifier, nonce, expiry, field) in [
        ("a".repeat(42), nonce.clone(), 2_000, "pkce_verifier"),
        ("a".repeat(129), nonce.clone(), 2_000, "pkce_verifier"),
        (
            format!("{}=", "a".repeat(42)),
            nonce.clone(),
            2_000,
            "pkce_verifier",
        ),
        (verifier.clone(), "a".repeat(15), 2_000, "nonce"),
        (verifier.clone(), "a".repeat(257), 2_000, "nonce"),
        (
            verifier.clone(),
            format!("{}.", "a".repeat(15)),
            2_000,
            "nonce",
        ),
        (verifier.clone(), nonce.clone(), 0, "expires_at_ms"),
        (verifier, nonce, -1, "expires_at_ms"),
    ] {
        let error = BrowserLoginAttempt::try_new(BrowserLoginAttemptInput {
            state_digest: digest('a'),
            provider_digest: digest('d'),
            browser_digest: digest('b'),
            pkce_verifier: verifier.clone(),
            nonce: nonce.clone(),
            expires_at: instant(expiry),
        })
        .unwrap_err();
        let field = format!("identity.browser_login_attempts.{field}");
        for diagnostic in [format!("{error:?}"), error.to_string()] {
            assert!(diagnostic.contains(&field));
            assert!(!diagnostic.contains(&verifier));
            assert!(!diagnostic.contains(&nonce));
        }
    }
}

#[test]
fn session_rejects_malformed_digests_and_nonpositive_expiry() {
    let evidence = session('a', 2_000);
    for (credential, provider, expiry) in [
        (digest('A'), digest('d'), 2_000),
        (digest('a'), digest('g'), 2_000),
        (digest('a'), "d".repeat(65), 2_000),
        (digest('a'), digest('d'), 0),
        (digest('a'), digest('d'), -1),
    ] {
        let input = BrowserSessionInput {
            credential_digest: credential.clone(),
            provider_digest: provider.clone(),
            identity: evidence.identity().clone(),
            actor_id: evidence.actor_id().clone(),
            expires_at: instant(expiry),
        };
        let input_debug = format!("{input:?}");
        let error = BrowserSession::try_new(input).unwrap_err();
        let diagnostics = format!("{input_debug} {error:?} {error}");
        for private in [
            credential.as_str(),
            provider.as_str(),
            AUTHORITY,
            SUBJECT,
            "operator-a",
        ] {
            assert!(!diagnostics.contains(private));
        }
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn login_attempt_round_trip_is_bound_to_browser_and_consumed_once(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    let repository = PostgresBrowserIdentityRepository::new(pool);
    let attempt = login_attempt('a', 2_000);
    repository.insert_login_attempt(&attempt).await?;

    assert!(
        repository
            .consume_login_attempt(&digest('a'), &digest('c'), instant(1_000))
            .await?
            .is_none()
    );
    assert_eq!(
        repository
            .consume_login_attempt(&digest('a'), &digest('b'), instant(1_999))
            .await?,
        Some(attempt.clone())
    );
    assert!(
        repository
            .consume_login_attempt(&digest('a'), &digest('b'), instant(1_999))
            .await?
            .is_none()
    );
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn concurrent_login_consumption_has_exactly_one_winner(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    let repository = PostgresBrowserIdentityRepository::new(pool);
    let attempt = login_attempt('a', 2_000);
    repository.insert_login_attempt(&attempt).await?;

    let state_digest = digest('a');
    let browser_digest = digest('b');
    let (first, second) = tokio::join!(
        repository.consume_login_attempt(&state_digest, &browser_digest, instant(1_000)),
        repository.consume_login_attempt(&state_digest, &browser_digest, instant(1_000)),
    );
    let first = first?;
    let second = second?;
    assert_eq!(
        usize::from(first.is_some()) + usize::from(second.is_some()),
        1
    );
    assert_eq!(first.or(second), Some(attempt));
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn login_deadline_is_exclusive_and_cleanup_removes_retained_secrets(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    let repository = PostgresBrowserIdentityRepository::new(pool.clone());
    let attempt = login_attempt('a', 2_000);
    repository.insert_login_attempt(&attempt).await?;

    assert!(
        repository
            .consume_login_attempt(&digest('a'), &digest('b'), instant(2_000))
            .await?
            .is_none()
    );
    repository.delete_expired(instant(2_000)).await?;
    assert_eq!(row_count(&pool, EvidenceTable::LoginAttempts).await?, 0);
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn session_preserves_exact_identity_and_expires_at_its_deadline(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed_actor(&pool).await?;
    let repository = PostgresBrowserIdentityRepository::new(pool);
    let session = session('a', 2_000);
    repository.insert_session(&session).await?;

    assert_eq!(
        repository
            .find_session(&digest('a'), instant(1_999))
            .await?,
        Some(session.clone())
    );
    assert!(
        repository
            .find_session(&digest('a'), instant(2_000))
            .await?
            .is_none()
    );
    assert!(
        repository
            .find_session(&digest('c'), instant(1_000))
            .await?
            .is_none()
    );
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn logout_deletes_only_the_exact_session_and_is_repeatable(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed_actor(&pool).await?;
    let repository = PostgresBrowserIdentityRepository::new(pool);
    let first = session('a', 2_000);
    let second = session('c', 2_000);
    repository.insert_session(&first).await?;
    repository.insert_session(&second).await?;

    repository.delete_session(&digest('a')).await?;
    repository.delete_session(&digest('a')).await?;
    assert!(
        repository
            .find_session(&digest('a'), instant(1_000))
            .await?
            .is_none()
    );
    assert_eq!(
        repository
            .find_session(&digest('c'), instant(1_000))
            .await?,
        Some(second)
    );
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn logout_cancels_only_the_matching_browsers_pending_login_attempts(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    let repository = PostgresBrowserIdentityRepository::new(pool);
    let first = login_attempt('a', 2_000);
    let second = login_attempt('c', 2_000);
    let other_browser = BrowserLoginAttempt::try_new(BrowserLoginAttemptInput {
        state_digest: digest('d'),
        provider_digest: digest('d'),
        browser_digest: digest('e'),
        pkce_verifier: PKCE_VERIFIER.to_owned(),
        nonce: NONCE.to_owned(),
        expires_at: instant(2_000),
    })?;
    repository.insert_login_attempt(&first).await?;
    repository.insert_login_attempt(&second).await?;
    repository.insert_login_attempt(&other_browser).await?;

    repository.delete_login_attempts(&digest('b')).await?;
    repository.delete_login_attempts(&digest('b')).await?;
    for state in ['a', 'c'] {
        assert!(
            repository
                .consume_login_attempt(&digest(state), &digest('b'), instant(1_000))
                .await?
                .is_none()
        );
    }
    assert_eq!(
        repository
            .consume_login_attempt(&digest('d'), &digest('e'), instant(1_000))
            .await?,
        Some(other_browser)
    );
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn cleanup_deletes_both_expired_tables_and_preserves_unexpired_evidence(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed_actor(&pool).await?;
    let repository = PostgresBrowserIdentityRepository::new(pool.clone());
    let expired_attempt = login_attempt('a', 1_000);
    let active_attempt = login_attempt('c', 1_001);
    let expired_session = session('a', 1_000);
    let active_session = session('c', 1_001);
    repository.insert_login_attempt(&expired_attempt).await?;
    repository.insert_login_attempt(&active_attempt).await?;
    repository.insert_session(&expired_session).await?;
    repository.insert_session(&active_session).await?;

    repository.delete_expired(instant(1_000)).await?;
    repository.delete_expired(instant(1_000)).await?;
    assert_eq!(row_count(&pool, EvidenceTable::LoginAttempts).await?, 1);
    assert_eq!(row_count(&pool, EvidenceTable::Sessions).await?, 1);
    assert_eq!(
        repository
            .find_session(&digest('c'), instant(1_000))
            .await?,
        Some(active_session)
    );
    assert_eq!(
        repository
            .consume_login_attempt(&digest('c'), &digest('b'), instant(1_000))
            .await?,
        Some(active_attempt)
    );
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn durable_login_constraints_reject_unbounded_or_malformed_evidence(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    for (field, value, expected) in [
        (
            "state",
            digest('A'),
            "ck_browser_login_attempts_state_digest",
        ),
        (
            "provider",
            digest('A'),
            "ck_browser_login_attempts_provider_digest",
        ),
        (
            "browser",
            "raw-cookie".to_owned(),
            "ck_browser_login_attempts_browser_digest",
        ),
        (
            "verifier",
            "short".to_owned(),
            "ck_browser_login_attempts_pkce_verifier",
        ),
        (
            "verifier",
            "a".repeat(129),
            "ck_browser_login_attempts_pkce_verifier",
        ),
        (
            "nonce",
            "short".to_owned(),
            "ck_browser_login_attempts_nonce",
        ),
        ("nonce", "a".repeat(257), "ck_browser_login_attempts_nonce"),
        ("expiry", "0".to_owned(), "ck_browser_login_attempts_expiry"),
    ] {
        let mut state = digest('a');
        let mut provider = digest('d');
        let mut browser = digest('b');
        let mut verifier = PKCE_VERIFIER.to_owned();
        let mut nonce = NONCE.to_owned();
        let mut expiry = 2_000_i64;
        match field {
            "state" => state = value,
            "provider" => provider = value,
            "browser" => browser = value,
            "verifier" => verifier = value,
            "nonce" => nonce = value,
            "expiry" => expiry = value.parse()?,
            _ => panic!("unknown fixture field: {field}"),
        }
        let error = sqlx::query(indoc::indoc! { r"
            INSERT INTO identity.browser_login_attempts (
                state_digest,
                provider_digest,
                browser_digest,
                pkce_verifier,
                nonce,
                expires_at_ms)
            VALUES (
                $1,
                $2,
                $3,
                $4,
                $5,
                $6)
        " })
        .bind(state)
        .bind(provider)
        .bind(browser)
        .bind(verifier)
        .bind(nonce)
        .bind(expiry)
        .execute(&pool)
        .await
        .unwrap_err();
        assert_invariant(&error, expected);
    }
    let repository = PostgresBrowserIdentityRepository::new(pool);
    for (state, nonce, verifier) in [
        (
            'a',
            "AZaz09_-".repeat(2),
            format!("{}-._", "AZaz09-._~".repeat(4)),
        ),
        ('c', "AZaz09_-".repeat(32), "~".repeat(128)),
    ] {
        let valid = BrowserLoginAttempt::try_new(BrowserLoginAttemptInput {
            state_digest: digest(state),
            provider_digest: digest('d'),
            browser_digest: digest('b'),
            pkce_verifier: verifier,
            nonce,
            expires_at: instant(1),
        })?;
        repository.insert_login_attempt(&valid).await?;
        assert_eq!(
            repository
                .consume_login_attempt(&digest(state), &digest('b'), instant(0))
                .await?,
            Some(valid),
        );
    }
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn session_constraints_require_digest_expiry_and_registered_actor(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed_actor(&pool).await?;
    for (credential, provider, expiry, expected) in [
        (
            digest('A'),
            digest('d'),
            2_000_i64,
            "ck_browser_sessions_credential_digest",
        ),
        (
            digest('a'),
            digest('A'),
            2_000_i64,
            "ck_browser_sessions_provider_digest",
        ),
        (digest('a'), digest('d'), 0, "ck_browser_sessions_expiry"),
    ] {
        let error = sqlx::query(indoc::indoc! { r"
            INSERT INTO identity.browser_sessions (
                credential_digest,
                provider_digest,
                authority_id,
                subject,
                actor_id,
                expires_at_ms)
            VALUES (
                $1,
                $2,
                $3,
                $4,
                $5,
                $6)
        " })
        .bind(credential)
        .bind(provider)
        .bind(AUTHORITY)
        .bind(SUBJECT)
        .bind("operator-a")
        .bind(expiry)
        .execute(&pool)
        .await
        .unwrap_err();
        assert_invariant(&error, expected);
    }

    let repository = PostgresBrowserIdentityRepository::new(pool);
    let valid = session('a', 2_000);
    let invalid = BrowserSession::try_new(BrowserSessionInput {
        credential_digest: digest('a'),
        provider_digest: valid.provider_digest().to_owned(),
        identity: valid.identity().clone(),
        actor_id: ActorId::new("actor-missing")?,
        expires_at: valid.expires_at(),
    })?;
    assert!(matches!(
        repository.insert_session(&invalid).await.unwrap_err(),
        PostgresRepositoryError::InvalidReference { constraint: Some(name), .. }
            if name == "fk_browser_sessions_actor"
    ));

    repository.insert_session(&valid).await?;
    assert!(matches!(
        repository.insert_session(&valid).await.unwrap_err(),
        PostgresRepositoryError::Conflict { constraint: Some(name), .. }
            if name == "pk_browser_sessions"
    ));
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn authentication_evidence_cannot_be_updated_to_extend_expiry(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed_actor(&pool).await?;
    let repository = PostgresBrowserIdentityRepository::new(pool.clone());
    repository
        .insert_login_attempt(&login_attempt('a', 2_000))
        .await?;
    repository.insert_session(&session('a', 2_000)).await?;

    for statement in [
        "UPDATE identity.browser_login_attempts SET expires_at_ms = 3000",
        "UPDATE identity.browser_sessions SET expires_at_ms = 3000",
    ] {
        let error = sqlx::query(statement).execute(&pool).await.unwrap_err();
        assert_eq!(
            error
                .as_database_error()
                .and_then(sqlx::error::DatabaseError::constraint),
            Some("ck_browser_identity_immutable")
        );
    }
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn consuming_a_malformed_persisted_login_attempt_rejects_it_and_removes_it(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    let repository = PostgresBrowserIdentityRepository::new(pool.clone());
    let attempt = login_attempt('a', 2_000);
    repository.insert_login_attempt(&attempt).await?;

    sqlx::query("ALTER TABLE identity.browser_login_attempts DROP CONSTRAINT ck_browser_login_attempts_nonce")
        .execute(&pool)
        .await?;
    sqlx::query("ALTER TABLE identity.browser_login_attempts DISABLE TRIGGER trg_browser_login_attempts_immutable")
        .execute(&pool)
        .await?;
    let corrupt_nonce = "synthetic.invalid.nonce";
    sqlx::query("UPDATE identity.browser_login_attempts SET nonce = $1")
        .bind(corrupt_nonce)
        .execute(&pool)
        .await?;

    let error = repository
        .consume_login_attempt(&digest('a'), &digest('b'), instant(1_000))
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        PostgresRepositoryError::CorruptData {
            field: "identity.browser_login_attempts.nonce",
            ..
        }
    ));
    assert!(!format!("{error:?} {error}").contains(corrupt_nonce));
    assert!(
        repository
            .consume_login_attempt(&digest('a'), &digest('b'), instant(1_000))
            .await?
            .is_none()
    );
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn malformed_persisted_session_fails_reconstruction(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed_actor(&pool).await?;
    let repository = PostgresBrowserIdentityRepository::new(pool.clone());
    let evidence = session('a', 2_000);
    repository.insert_session(&evidence).await?;

    sqlx::query(
        "ALTER TABLE identity.browser_sessions DROP CONSTRAINT ck_browser_sessions_provider_digest",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "ALTER TABLE identity.browser_sessions DISABLE TRIGGER trg_browser_sessions_immutable",
    )
    .execute(&pool)
    .await?;
    let corrupt_digest = "synthetic.invalid.digest";
    sqlx::query("UPDATE identity.browser_sessions SET provider_digest = $1")
        .bind(corrupt_digest)
        .execute(&pool)
        .await?;

    let error = repository
        .find_session(&digest('a'), instant(1_000))
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        PostgresRepositoryError::CorruptData {
            field: "identity.browser_sessions.provider_digest",
            ..
        }
    ));
    assert!(!format!("{error:?} {error}").contains(corrupt_digest));
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn persisted_subject_is_revalidated_even_if_database_constraints_are_bypassed(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed_actor(&pool).await?;
    let repository = PostgresBrowserIdentityRepository::new(pool.clone());
    let evidence = session('a', 2_000);
    repository.insert_session(&evidence).await?;

    // Only this isolated test database permits damage simulation. Production
    // callers cannot replace identity evidence or bypass these constraints.
    sqlx::query!(
        "ALTER TABLE identity.browser_sessions DROP CONSTRAINT ck_browser_sessions_subject"
    )
    .execute(&pool)
    .await?;
    sqlx::query!(
        "ALTER TABLE identity.browser_sessions DISABLE TRIGGER trg_browser_sessions_immutable"
    )
    .execute(&pool)
    .await?;
    sqlx::query!("UPDATE identity.browser_sessions SET subject = ''")
        .execute(&pool)
        .await?;
    assert!(matches!(
        repository
            .find_session(&digest('a'), instant(1_000))
            .await
            .unwrap_err(),
        PostgresRepositoryError::CorruptData {
            field: "identity.browser_sessions.subject",
            ..
        }
    ));
    Ok(())
}

#[test]
fn debug_output_never_contains_authentication_or_private_login_material() {
    let attempt = login_attempt('a', 2_000);
    let evidence = session('a', 2_000);
    let attempt_debug = format!("{attempt:?}");
    let session_debug = format!("{evidence:?}");
    for private in [
        digest('a').as_str(),
        attempt.provider_digest(),
        digest('b').as_str(),
        attempt.pkce_verifier(),
        attempt.nonce(),
    ] {
        assert!(!attempt_debug.contains(private));
    }
    for private in [
        digest('a').as_str(),
        evidence.provider_digest(),
        evidence.identity().authority_id().as_str(),
        evidence.identity().subject().as_str(),
        evidence.actor_id().as_str(),
    ] {
        assert!(!session_debug.contains(private));
    }
}

fn digest(character: char) -> String {
    character.to_string().repeat(64)
}

fn instant(value: i64) -> UnixTimeMillis {
    UnixTimeMillis::new(value)
}

fn login_attempt(character: char, expires_at_ms: i64) -> BrowserLoginAttempt {
    BrowserLoginAttempt::try_new(BrowserLoginAttemptInput {
        state_digest: digest(character),
        provider_digest: digest('d'),
        browser_digest: digest('b'),
        pkce_verifier: PKCE_VERIFIER.to_owned(),
        nonce: NONCE.to_owned(),
        expires_at: instant(expires_at_ms),
    })
    .expect("valid test login attempt")
}

fn session(character: char, expires_at_ms: i64) -> BrowserSession {
    BrowserSession::try_new(BrowserSessionInput {
        credential_digest: digest(character),
        provider_digest: digest('d'),
        identity: ExternalIdentity::new(
            IdentityAuthorityId::new(AUTHORITY).expect("valid test authority"),
            ExternalIdentitySubject::new(SUBJECT).expect("valid exact opaque test subject"),
        ),
        actor_id: ActorId::new("operator-a").expect("valid test actor"),
        expires_at: instant(expires_at_ms),
    })
    .expect("valid test session")
}

async fn seed_actor(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query!("INSERT INTO identity.actors ( actor_id) VALUES ( 'operator-a')")
        .execute(pool)
        .await?;
    Ok(())
}

enum EvidenceTable {
    LoginAttempts,
    Sessions,
}

async fn row_count(pool: &PgPool, table: EvidenceTable) -> sqlx::Result<i64> {
    match table {
        EvidenceTable::LoginAttempts => {
            sqlx::query_scalar!(
                r#"SELECT count(*) AS "count!" FROM identity.browser_login_attempts"#
            )
            .fetch_one(pool)
            .await
        }
        EvidenceTable::Sessions => {
            sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM identity.browser_sessions"#)
                .fetch_one(pool)
                .await
        }
    }
}

fn assert_invariant(error: &sqlx::Error, expected: &str) {
    let error = error
        .as_database_error()
        .expect("PostgreSQL constraint failure");
    assert_eq!(error.code().as_deref(), Some("23514"));
    assert_eq!(error.constraint(), Some(expected));
}
