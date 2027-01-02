use super::{PostgresTcpOwner, Withheld};
use fleetiq_ingestion::tcp_custody::Claim;
use fleetiq_ingestion::tcp_reset::{Decision, Declaration};
use sqlx::{PgConnection, Postgres, Transaction};

pub(in crate::ingestion) async fn lock_history(
    db: &mut PgConnection,
    tenant: &str,
    device: &str,
) -> Result<(), Withheld> {
    sqlx::query!(
        "SELECT pg_advisory_xact_lock(hashtext($1), hashtext($2))",
        tenant,
        device
    )
    .execute(db)
    .await
    .map_err(|_| Withheld)?;
    Ok(())
}

impl PostgresTcpOwner {
    /// Resolve boots for an isolated fixture with verified original continuity.
    /// Settlement rechecks these proposals under the history lock.
    /// # Errors
    /// Withhold new custody on unavailable or inconsistent history.
    pub async fn bench_periods(&self, queue: u8, boots: &[i64]) -> Result<Vec<u32>, Withheld> {
        let rows = sqlx::query_file!(
            "src/ingestion/tcp_owner/queue.sql",
            self.tenant.as_str(),
            self.device.as_str(),
            boots,
            i16::from(queue)
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|_| Withheld)?;
        rows.into_iter()
            .map(|row| u32::try_from(row.period).map_err(|_| Withheld))
            .collect()
    }

    pub(in crate::ingestion) async fn check_periods(
        &self,
        db: &mut PgConnection,
        queue: u8,
        packet: &[Claim<'_>],
    ) -> Result<(), Withheld> {
        let tenant = self.tenant.as_str();
        let device = self.device.as_str();
        // Validate all concurrent position claims together before allowing
        // any one of them to create a winner or a dispute.
        let (boots, periods): (Vec<_>, Vec<_>) = packet
            .iter()
            .map(|item| {
                (
                    i64::from(item.copy.identity().boot),
                    item.proposal.period.map(i64::from),
                )
            })
            .unzip();
        let checked = sqlx::query_file!(
            "src/ingestion/tcp_owner/periods.sql",
            tenant,
            device,
            i16::from(queue),
            &boots,
            &periods as &[Option<i64>]
        )
        .fetch_one(db)
        .await
        .map_err(|_| Withheld)?;
        if checked.stale {
            return Err(Withheld);
        }
        Ok(())
    }

    async fn history(
        &self,
        db: &mut PgConnection,
        request: Declaration,
    ) -> Result<Decision, Withheld> {
        let tenant = self.tenant.as_str();
        let device = self.device.as_str();
        lock_history(db, tenant, device).await?;
        // A separate READ COMMITTED statement sees the winner after a lock wait.
        let row = sqlx::query_file!(
            "src/ingestion/tcp_owner/history.sql",
            tenant,
            device,
            i16::from(request.queue()),
            i64::from(request.boot()),
            if request.reason() == 1 {
                1_i64
            } else {
                i64::from(request.boot())
            }
        )
        .fetch_one(db)
        .await
        .map_err(|_| Withheld)?;
        Ok(request.decide(
            row.latest
                .map(u32::try_from)
                .transpose()
                .map_err(|_| Withheld)?,
            row.reason
                .map(u8::try_from)
                .transpose()
                .map_err(|_| Withheld)?,
            row.overlap,
        ))
    }

    /// Bind one reset to the current queue period or retain a refusal.
    /// # Errors
    /// Stale authority, unavailable history or uncertain commit withholds the ACK.
    pub async fn reset(&self, request: Declaration) -> Result<Decision, Withheld> {
        let mut tx = self.guard().await?;
        sqlx::query!("SET LOCAL synchronous_commit = 'on'")
            .execute(&mut *tx)
            .await
            .map_err(|_| Withheld)?;
        let decision = self.history(&mut tx, request).await?;
        sqlx::query_file!(
            "src/ingestion/tcp_owner/reset.sql",
            self.tenant.as_str(),
            self.device.as_str(),
            i16::from(request.queue()),
            i64::from(request.boot()),
            i16::from(request.reason()),
            i16::from(decision as u8)
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| Withheld)?;
        tx.commit().await.map_err(|_| Withheld)?;
        Ok(decision)
    }

    /// Fence each nonblocking ACK write against replacement and later resets.
    /// # Errors
    /// Refuse stale decisions even on a still-current socket.
    pub async fn reset_guard(
        &self,
        request: Declaration,
        decision: Decision,
    ) -> Result<Transaction<'static, Postgres>, Withheld> {
        let mut tx = self.guard().await?;
        let tenant = self.tenant.as_str();
        let device = self.device.as_str();
        lock_history(&mut tx, tenant, device).await?;
        sqlx::query_file!(
            "src/ingestion/tcp_owner/ack.sql",
            tenant,
            device,
            i16::from(request.queue()),
            i64::from(request.boot()),
            i16::from(request.reason()),
            i16::from(decision as u8)
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| Withheld)?;
        Ok(tx)
    }
}
