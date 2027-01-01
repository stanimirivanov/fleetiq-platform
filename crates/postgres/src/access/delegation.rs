use crate::{PostgresRepositoryError, error::corrupt};
use fleetiq_access::delegation::{Binding, LoginRegistry};
use fleetiq_domain::ActorId;
use sqlx::PgPool;

/// Durable original-actor bindings for the isolated pilot issuer.
#[derive(Clone, Debug)]
pub struct PostgresLoginRegistry {
    pool: PgPool,
}
impl PostgresLoginRegistry {
    /// Use only with the private issuer and reader adapters.
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl LoginRegistry for PostgresLoginRegistry {
    type Error = PostgresRepositoryError;

    async fn register(&self, b: &Binding<'_>) -> Result<bool, Self::Error> {
        let c = b.claims();
        let s = b.status();
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(PostgresRepositoryError::Database)?;
        // Hold the identity and actor through insertion so that a concurrent detach
        // or suspension either prevents admission or observes this row in its trigger.
        sqlx::query!(
            r"
            INSERT INTO identity.delegated_logins (
                issuance,
                session_digest,
                trust_digest,
                issuer,
                authority_id,
                subject,
                actor_id,
                roster_instance,
                eligibility_revision,
                issued_ms,
                expires_ms,
                closed)
            SELECT $1,
                $2,
                $3,
                $4,
                m.authority_id,
                m.subject,
                a.actor_id,
                $7,
                $8,
                $9,
                $10,
                FALSE
            FROM identity.external_actor_identities AS m
                INNER JOIN identity.actors AS a ON a.actor_id = m.actor_id
            WHERE m.authority_id = $5
                AND m.subject = $6
                AND a.is_active FOR SHARE OF m,
                a
            ON CONFLICT
                DO NOTHING
            ",
            &c.issuance[..],
            &c.session[..],
            &b.profile().trust[..],
            &c.issuer,
            c.identity.authority_id().as_str(),
            c.identity.subject().as_str(),
            &s.authority_instance[..],
            s.revision,
            c.issued_ms,
            c.expires_ms
        )
        .execute(&mut *tx)
        .await
        .map_err(PostgresRepositoryError::Database)?;
        let accepted = find(&mut tx, b).await?.is_some();
        tx.commit()
            .await
            .map_err(PostgresRepositoryError::Database)?;
        Ok(accepted)
    }
    async fn resolve(&self, b: &Binding<'_>) -> Result<Option<ActorId>, Self::Error> {
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(PostgresRepositoryError::Database)?;
        find(&mut conn, b).await
    }
    async fn close(&self, issuance: &[u8; 32]) -> Result<(), Self::Error> {
        sqlx::query!(
            r"
            INSERT INTO identity.delegated_logins (
                issuance,
                closed)
            VALUES (
                $1,
                TRUE)
            ON CONFLICT (
                issuance)
                DO UPDATE SET
                    closed = TRUE
            ",
            &issuance[..]
        )
        .execute(&self.pool)
        .await
        .map_err(PostgresRepositoryError::Database)?;
        Ok(())
    }
}

async fn find(
    conn: &mut sqlx::PgConnection,
    b: &Binding<'_>,
) -> Result<Option<ActorId>, PostgresRepositoryError> {
    let c = b.claims();
    let s = b.status();
    let id = sqlx::query_scalar!(
        r"
            SELECT a.actor_id
            FROM identity.delegated_logins AS l
                INNER JOIN identity.external_actor_identities AS m ON m.authority_id = l.authority_id
                    AND m.subject = l.subject
                    AND m.actor_id = l.actor_id
                INNER JOIN identity.actors AS a ON a.actor_id = m.actor_id
            WHERE l.issuance = $1
                AND l.session_digest = $2
                AND l.trust_digest = $3
                AND l.issuer = $4
                AND l.authority_id = $5
                AND l.subject = $6
                AND l.roster_instance = $7
                AND l.eligibility_revision = $8
                AND l.issued_ms = $9
                AND l.expires_ms = $10
                AND NOT l.closed
                AND a.is_active
            ",
        &c.issuance[..],
        &c.session[..],
        &b.profile().trust[..],
        &c.issuer,
        c.identity.authority_id().as_str(),
        c.identity.subject().as_str(),
        &s.authority_instance[..],
        s.revision,
        c.issued_ms,
        c.expires_ms
    )
    .fetch_optional(conn)
    .await
    .map_err(PostgresRepositoryError::Database)?;
    id.map(ActorId::new)
        .transpose()
        .map_err(|e| corrupt("identity.delegated_logins.actor_id", e))
}
