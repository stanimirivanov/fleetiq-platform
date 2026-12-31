//! Single-copy custody. No receipt is constructed by this adapter.
use fleetiq_domain::UnixTimeMillis;
use fleetiq_ingestion::{
    ProtocolChannelId,
    tcp_custody::{Acceptance, Proposal, RecordCopy, RecordCustody, RoutePin, Withheld},
};
use fleetiq_protocol_sdk::record_wire::RecordPins;
use sqlx::{PgConnection, PgPool};

/// Postgres exact-copy ledger for a registered device.
#[derive(Clone, Debug)]
pub struct PostgresRecordCustody {
    pool: PgPool,
}

impl PostgresRecordCustody {
    /// Share the bounded application pool.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

async fn exact(
    db: &mut PgConnection,
    copy: RecordCopy<'_>,
) -> Result<Option<Acceptance>, Withheld> {
    let digest = copy.digest();
    let row = sqlx::query_file!(
        "src/ingestion/tcp_custody/lookup.sql",
        copy.tenant().as_str(),
        copy.device().as_str(),
        i16::from(copy.packet_type()),
        digest.as_slice(),
        copy.body(),
    )
    .fetch_optional(db)
    .await
    .map_err(|_| Withheld)?;
    row.map(|r| {
        Ok(Acceptance {
            work_id: r.copy_id,
            period: r.period_boot.try_into().map_err(|_| Withheld)?,
            received_at: UnixTimeMillis::new(r.received_at_ms),
            pin: RoutePin {
                channel: ProtocolChannelId::new(r.channel_id).map_err(|_| Withheld)?,
                revision: u32::try_from(r.route_revision)
                    .ok()
                    .and_then(std::num::NonZeroU32::new)
                    .ok_or(Withheld)?,
                reader: r.reader.0,
            },
        })
    })
    .transpose()
}

impl RecordCustody for PostgresRecordCustody {
    async fn lookup(&self, copy: RecordCopy<'_>) -> Result<Option<Acceptance>, Withheld> {
        let mut db = self.pool.acquire().await.map_err(|_| Withheld)?;
        exact(&mut db, copy).await
    }

    async fn accept(
        &self,
        copy: RecordCopy<'_>,
        proposal: &Proposal,
    ) -> Result<Acceptance, Withheld> {
        let tenant = copy.tenant().as_str();
        let device = copy.device().as_str();
        let mut tx = self.pool.begin().await.map_err(|_| Withheld)?;
        sqlx::query!("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
            .execute(&mut *tx)
            .await
            .map_err(|_| Withheld)?;
        sqlx::query!("SET LOCAL synchronous_commit = 'on'")
            .execute(&mut *tx)
            .await
            .map_err(|_| Withheld)?;
        // ADR 0187: share the MQTT device lock. A separate statement after
        // waiting sees the winner even when the previous snapshot was empty.
        sqlx::query!(
            "SELECT pg_advisory_xact_lock(hashtext($1), hashtext($2))",
            tenant,
            device
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| Withheld)?;
        if let Some(prior) = exact(&mut tx, copy).await? {
            tx.rollback().await.map_err(|_| Withheld)?;
            return Ok(prior);
        }
        let key = copy.identity();
        let period = proposal.period.filter(|p| *p <= key.boot).ok_or(Withheld)?;
        let reader = serde_json::to_value(&proposal.pin.reader).map_err(|_| Withheld)?;
        let row = sqlx::query_file!(
            "src/ingestion/tcp_custody/accept.sql",
            tenant,
            device,
            i16::from(copy.packet_type()),
            i16::from(key.queue),
            i64::from(key.boot),
            i64::from(key.sequence),
            i64::from(period),
            copy.body(),
            proposal.received_at.get(),
            proposal.pin.channel.as_str(),
            i64::from(proposal.pin.revision.get()),
            reader,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| Withheld)?;
        tx.commit().await.map_err(|_| Withheld)?;
        Ok(Acceptance {
            work_id: row.copy_id,
            period,
            received_at: proposal.received_at,
            pin: proposal.pin.clone(),
        })
    }
}
