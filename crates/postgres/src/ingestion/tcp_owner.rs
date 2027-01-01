//! Serialize replacement and effect decisions on one canonical device row.
pub(super) mod reset;
mod snapshot;
use super::PostgresRecordCustody;
use fleetiq_domain::{AssetId, TenantId};
use fleetiq_ingestion::{
    record_routes::RecordRoute,
    tcp_custody::{Claim, RoutePin, Withheld},
};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use std::num::NonZeroU64;

/// Socket-local authority. Copies refer to the same epoch and never renew it.
#[derive(Clone)]
pub struct PostgresTcpOwner {
    pool: PgPool,
    tenant: TenantId,
    device: AssetId,
    pin: RoutePin,
    hello: String,
    generation: NonZeroU64,
}

impl std::fmt::Debug for PostgresTcpOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostgresTcpOwner").finish_non_exhaustive()
    }
}

impl PostgresTcpOwner {
    /// Replace the current owner only after host authorization. Revalidate the
    /// exact registration and reader under lock after any isolated work.
    /// # Errors
    /// A denial, exhausted counter or uncertain commit cannot authorize I/O.
    pub async fn claim(
        pool: &PgPool,
        tenant: &TenantId,
        route: &RecordRoute,
        hello: &[u8],
        pin: &RoutePin,
    ) -> Result<Self, Withheld> {
        if pin.channel != route.channel {
            return Err(Withheld);
        }
        let mut owner = Self {
            pool: pool.clone(),
            tenant: tenant.clone(),
            device: route.device.clone(),
            pin: pin.clone(),
            hello: std::str::from_utf8(hello).map_err(|_| Withheld)?.to_owned(),
            generation: NonZeroU64::MIN,
        };
        let mut tx = pool.begin().await.map_err(|_| Withheld)?;
        sqlx::query!("SET LOCAL synchronous_commit = 'on'")
            .execute(&mut *tx)
            .await
            .map_err(|_| Withheld)?;
        owner.registration(&mut tx).await?;
        let row = sqlx::query_file!(
            "src/ingestion/tcp_owner/claim.sql",
            tenant.as_str(),
            route.device.as_str(),
            pin.channel.as_str(),
            i64::from(pin.revision.get())
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| Withheld)?;
        owner.generation = u64::try_from(row.generation)
            .ok()
            .and_then(NonZeroU64::new)
            .ok_or(Withheld)?;
        tx.commit().await.map_err(|_| Withheld)?;
        Ok(owner)
    }

    /// Device-scoped epoch, independent of the socket task ID.
    #[must_use]
    pub const fn generation(&self) -> NonZeroU64 {
        self.generation
    }

    /// Bind all subsequent settlement attempts to this registration.
    #[must_use]
    pub fn custody(&self) -> PostgresRecordCustody {
        PostgresRecordCustody::fenced(self.pool.clone(), self.clone())
    }

    async fn registration(&self, db: &mut PgConnection) -> Result<(), Withheld> {
        let p = &self.pin.reader;
        sqlx::query_file!(
            "src/ingestion/tcp_owner/registration.sql",
            self.tenant.as_str(),
            self.device.as_str(),
            self.pin.channel.as_str(),
            i64::from(self.pin.revision.get()),
            self.hello,
            p.package_id,
            p.package_version,
            p.digest.as_slice(),
            p.execution.as_slice(),
            p.world,
            i32::try_from(p.policy).map_err(|_| Withheld)?
        )
        .fetch_one(db)
        .await
        .map_err(|_| Withheld)?;
        Ok(())
    }

    pub(super) fn matches_scope(
        &self,
        copy: fleetiq_ingestion::tcp_custody::RecordCopy<'_>,
        pin: &RoutePin,
    ) -> bool {
        copy.tenant() == &self.tenant && copy.device() == &self.device && pin == &self.pin
    }

    pub(super) async fn fence(
        &self,
        db: &mut PgConnection,
        claims: &[Claim<'_>],
    ) -> Result<(), Withheld> {
        if claims
            .iter()
            .any(|c| !self.matches_scope(c.copy, &c.proposal.pin))
        {
            return Err(Withheld);
        }
        self.registration(db).await?;
        sqlx::query_file!(
            "src/ingestion/tcp_owner/current.sql",
            self.tenant.as_str(),
            self.device.as_str(),
            self.pin.channel.as_str(),
            i64::from(self.pin.revision.get()),
            i64::try_from(self.generation.get()).map_err(|_| Withheld)?
        )
        .fetch_one(db)
        .await
        .map_err(|_| Withheld)?;
        Ok(())
    }

    /// Hold current authority through one decision or mutation in this transaction.
    /// Wait for socket readiness before entry. Never await peer I/O under lock.
    /// # Errors
    /// Stale, revoked or unverifiable generations receive no transaction.
    pub async fn guard(&self) -> Result<Transaction<'static, Postgres>, Withheld> {
        let mut tx = self.pool.begin().await.map_err(|_| Withheld)?;
        sqlx::query!("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
            .execute(&mut *tx)
            .await
            .map_err(|_| Withheld)?;
        self.fence(&mut tx, &[]).await?;
        Ok(tx)
    }

    /// Retire only this generation. Late disconnects cannot retire successors.
    /// # Errors
    /// On database failure a fresh authorization can still replace the row.
    pub async fn release(&self) -> Result<(), Withheld> {
        sqlx::query_file!(
            "src/ingestion/tcp_owner/release.sql",
            self.tenant.as_str(),
            self.device.as_str(),
            i64::try_from(self.generation.get()).map_err(|_| Withheld)?
        )
        .execute(&self.pool)
        .await
        .map_err(|_| Withheld)?;
        Ok(())
    }
}
