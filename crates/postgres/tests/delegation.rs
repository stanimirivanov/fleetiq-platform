//! Registration, final authorization and irreversible closure on real PostgreSQL.
#![cfg(test)]
use fleetiq_access::delegation::{Claims, LoginRegistry, Profile, Status};
use fleetiq_domain::{ExternalIdentity, ExternalIdentitySubject, IdentityAuthorityId};
use fleetiq_postgres::PostgresLoginRegistry;
use sqlx::PgPool;
type Result = std::result::Result<(), Box<dyn std::error::Error>>;

fn fixture() -> (Profile, Claims, Status) {
    let identity = ExternalIdentity::new(
        IdentityAuthorityId::new("specialists").expect("valid synthetic identity"),
        ExternalIdentitySubject::new("Alpha").expect("valid synthetic identity"),
    );
    let profile = Profile {
        issuer: "https://issuer.invalid".into(),
        authority: identity.authority_id().clone(),
        trust: [7; 32],
    };
    let claims = Claims {
        issuer: profile.issuer.clone(),
        client: "fleetiq-grafana-broker-pilot-01".into(),
        audiences: vec!["urn:fleetiq:delegated-history:pilot-01".into()],
        scope: "fleetiq.history.read".into(),
        identity: identity.clone(),
        session: [1; 32],
        issuance: [2; 32],
        issued_ms: 1000,
        expires_ms: 301_000,
    };
    let status = Status {
        identity,
        session: claims.session,
        issuance: claims.issuance,
        eligible: true,
        revision: 1,
        authority_instance: [3; 32],
        observed_ms: 1000,
    };
    (profile, claims, status)
}

async fn seed(pool: &PgPool) -> Result {
    sqlx::query!(
        r"
            INSERT INTO identity.actors (
                actor_id)
            VALUES
                (
                    'alpha'),
                (
                    'bravo')
            "
    )
    .execute(pool)
    .await?;
    sqlx::query!(
        r"
            INSERT INTO identity.external_actor_identities (
                authority_id,
                subject,
                actor_id)
            VALUES (
                'specialists',
                'Alpha',
                'alpha')
            "
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn registration_requires_exact_facts_and_survives_reopen(pool: PgPool) -> Result {
    seed(&pool).await?;
    let db = PostgresLoginRegistry::new(pool.clone());
    let (p, c, s) = fixture();
    let b = p.verify(&c, Some(&s), 1000).expect("live");
    assert!(db.resolve(&b).await?.is_none());
    assert!(db.register(&b).await?);
    assert!(db.register(&b).await?);
    assert_eq!(db.resolve(&b).await?.expect("bound").as_str(), "alpha");
    let mut revised = s.clone();
    revised.revision += 1;
    let changed = p.verify(&c, Some(&revised), 1000).expect("new status");
    assert!(!db.register(&changed).await?);
    assert!(db.resolve(&changed).await?.is_none());
    db.close(&c.issuance).await?;
    let reopened = PostgresLoginRegistry::new(pool);
    assert!(reopened.resolve(&b).await?.is_none());
    assert!(!reopened.register(&b).await?);
    Ok(())
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn closure_wins_registration_without_closing_sibling(pool: PgPool) -> Result {
    seed(&pool).await?;
    let db = PostgresLoginRegistry::new(pool);
    let (p, c, s) = fixture();
    let sibling = p.verify(&c, Some(&s), 1000).expect("live");
    assert!(db.register(&sibling).await?);
    for id in 4..8 {
        let mut copy = c.clone();
        copy.issuance = [id; 32];
        copy.session = [id + 10; 32];
        let mut observed = s.clone();
        observed.issuance = copy.issuance;
        observed.session = copy.session;
        let b = p.verify(&copy, Some(&observed), 1000).expect("live");
        if id == 4 {
            db.close(&copy.issuance).await?;
        }
        let (registered, closed) = tokio::join!(db.register(&b), db.close(&copy.issuance));
        registered?;
        closed?;
        assert!(!db.register(&b).await?);
        assert!(db.resolve(&b).await?.is_none());
        assert!(db.resolve(&sibling).await?.is_some());
    }
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn remap_and_suspension_are_terminal_even_after_restoration(pool: PgPool) -> Result {
    seed(&pool).await?;
    let db = PostgresLoginRegistry::new(pool.clone());
    let (p, mut c, mut s) = fixture();
    let b = p.verify(&c, Some(&s), 1000).expect("live");
    assert!(db.register(&b).await?);
    let change = sqlx::query!(
        r"
            UPDATE
                identity.external_actor_identities
            SET actor_id = 'bravo'
            WHERE subject = 'Alpha'
            "
    );
    let (result, update) = tokio::join!(db.register(&b), change.execute(&pool));
    result?;
    update?;
    assert!(db.resolve(&b).await?.is_none());
    sqlx::query!(
        r"
            UPDATE
                identity.external_actor_identities
            SET actor_id = 'alpha'
            WHERE subject = 'Alpha'
            "
    )
    .execute(&pool)
    .await?;
    assert!(!db.register(&b).await?);
    c.session = [9; 32];
    s.session = c.session;
    c.issuance = [8; 32];
    s.issuance = c.issuance;
    let fresh = p.verify(&c, Some(&s), 1000).expect("live");
    assert!(db.register(&fresh).await?);
    let suspend = sqlx::query!(
        r"
            UPDATE
                identity.actors
            SET is_active = FALSE
            WHERE actor_id = 'alpha'
            "
    );
    let (result, update) = tokio::join!(db.register(&fresh), suspend.execute(&pool));
    result?;
    update?;
    sqlx::query!(
        r"
            UPDATE
                identity.actors
            SET is_active = TRUE
            WHERE actor_id = 'alpha'
            "
    )
    .execute(&pool)
    .await?;
    assert!(db.resolve(&fresh).await?.is_none());
    assert!(!db.register(&fresh).await?);
    Ok(())
}
