//! Single-copy custody. No receipt is constructed by this adapter.
mod catalogue;
pub use catalogue::BenchPlan;
use fleetiq_domain::UnixTimeMillis;
use fleetiq_ingestion::{
    ProtocolChannelId,
    tcp_catalogue::BenchAnchor,
    tcp_custody::{
        Acceptance, Claim, Disposition, Proposal, Reason, RecordCopy, RecordCustody, RoutePin,
        Withheld,
    },
};
use fleetiq_protocol_sdk::record_wire::RecordPins;
use sqlx::{PgConnection, PgPool};

/// Postgres exact-copy ledger for a registered device.
#[derive(Clone, Debug)]
pub struct PostgresRecordCustody {
    pool: PgPool,
    owner: Option<super::PostgresTcpOwner>,
}

impl PostgresRecordCustody {
    /// Offline recovery only. Socket handlers must use [`crate::PostgresTcpOwner::custody`].
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool, owner: None }
    }

    pub(super) fn fenced(pool: PgPool, owner: super::PostgresTcpOwner) -> Self {
        Self {
            pool,
            owner: Some(owner),
        }
    }

    async fn fence(&self, db: &mut PgConnection, packet: &[Claim<'_>]) -> Result<(), Withheld> {
        if let Some(owner) = &self.owner {
            return owner.fence(db, packet).await;
        }
        let copy = packet.first().ok_or(Withheld)?.copy;
        let tenant = copy.tenant().as_str();
        let device = copy.device().as_str();
        // Serialize offline qualification against the first claim. Once a
        // device has had a socket, even disconnect cannot reopen this path.
        sqlx::query_file!("src/ingestion/tcp_owner/offline.sql", tenant, device)
            .fetch_one(&mut *db)
            .await
            .map_err(|_| Withheld)?;
        if sqlx::query_file!("src/ingestion/tcp_owner/unused.sql", tenant, device)
            .fetch_optional(&mut *db)
            .await
            .map_err(|_| Withheld)?
            .is_some()
        {
            return Err(Withheld);
        }
        Ok(())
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

async fn outcome(
    db: &mut PgConnection,
    copy: RecordCopy<'_>,
) -> Result<Option<Disposition>, Withheld> {
    let digest = copy.digest();
    if let Some(work) = exact(db, copy).await? {
        return Ok(Some(Disposition::Accepted {
            digest,
            work: Box::new(work),
        }));
    }
    let row = sqlx::query_file!(
        "src/ingestion/tcp_custody/alert.sql",
        copy.tenant().as_str(),
        copy.device().as_str(),
        i16::from(copy.packet_type()),
        digest.as_slice(),
        copy.body()
    )
    .fetch_optional(db)
    .await
    .map_err(|_| Withheld)?;
    row.map(|r| {
        Ok(Disposition::Quarantined {
            digest,
            alert_id: r.copy_id,
            period: r.period_boot.try_into().map_err(|_| Withheld)?,
            reason: match r.reason.as_str() {
                "invalid_content" => Reason::InvalidContent,
                "changed_body" => Reason::ChangedBody,
                "sequence_collision" => Reason::SequenceCollision,
                _ => return Err(Withheld),
            },
        })
    })
    .transpose()
}

impl RecordCustody for PostgresRecordCustody {
    async fn outcome(&self, copy: RecordCopy<'_>) -> Result<Option<Disposition>, Withheld> {
        let mut db = self.pool.acquire().await.map_err(|_| Withheld)?;
        outcome(&mut db, copy).await
    }

    async fn lookup(&self, copy: RecordCopy<'_>) -> Result<Option<Acceptance>, Withheld> {
        match self.outcome(copy).await? {
            Some(Disposition::Accepted { work, .. }) => Ok(Some(*work)),
            Some(Disposition::Quarantined { .. }) => Err(Withheld),
            None => Ok(None),
        }
    }

    async fn accept(
        &self,
        copy: RecordCopy<'_>,
        proposal: &Proposal,
    ) -> Result<Acceptance, Withheld> {
        match self
            .commit_item(&[Claim::valid(copy, proposal)], 0, false, None)
            .await?
        {
            Disposition::Accepted { work, .. } => Ok(*work),
            Disposition::Quarantined { .. } => Err(Withheld),
        }
    }

    async fn settle(&self, packet: &[Claim<'_>], index: usize) -> Result<Disposition, Withheld> {
        self.commit_item(packet, index, true, None).await
    }
}

enum BenchEvidence<'a> {
    Samples(&'a BenchPlan<'a>),
    Anchor(&'a BenchAnchor<'a>),
}

impl BenchEvidence<'_> {
    async fn append(
        self,
        db: &mut PgConnection,
        copy: RecordCopy<'_>,
        work: &Acceptance,
    ) -> Result<(), Withheld> {
        match self {
            Self::Samples(plan) => {
                plan.append(db, copy, &work.pin, work.work_id, 1).await?;
            }
            Self::Anchor(anchor) => {
                let (utc, uptime) = anchor.pair(copy.body()).ok_or(Withheld)?;
                sqlx::query_file!(
                    "src/ingestion/tcp_custody/anchor.sql",
                    copy.tenant().as_str(),
                    copy.device().as_str(),
                    work.work_id,
                    bigdecimal::BigDecimal::from(utc),
                    bigdecimal::BigDecimal::from(uptime)
                )
                .execute(db)
                .await
                .map_err(|_| Withheld)?;
            }
        }
        Ok(())
    }
}

impl PostgresRecordCustody {
    /// Record the verified clock pair only with its accepted bench event.
    /// # Errors
    /// Withhold on mismatched evidence or failed custody.
    pub async fn settle_anchor(
        &self,
        packet: &[Claim<'_>],
        index: usize,
        anchor: &BenchAnchor<'_>,
    ) -> Result<Disposition, Withheld> {
        self.commit_item(packet, index, true, Some(BenchEvidence::Anchor(anchor)))
            .await
    }
}

impl PostgresRecordCustody {
    async fn commit_item(
        &self,
        packet: &[Claim<'_>],
        index: usize,
        allow_quarantine: bool,
        plan: Option<BenchEvidence<'_>>,
    ) -> Result<Disposition, Withheld> {
        let claim = Claim::packet_member(packet, index)?;
        let copy = claim.copy;
        let key = copy.identity();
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
        self.fence(&mut tx, packet).await?;
        super::tcp_owner::reset::lock_history(&mut tx, tenant, device).await?;
        if let Some(prior) = outcome(&mut tx, copy).await? {
            tx.rollback().await.map_err(|_| Withheld)?;
            return Ok(prior);
        }
        let period = verified_period(claim)?;
        if let Some(owner) = &self.owner {
            owner.check_periods(&mut tx, key.queue, packet).await?;
        }
        let mut bodies = vec![copy.body().to_vec()];
        for item in packet {
            let other = item.copy.identity();
            if other.sequence != key.sequence || other.boot == key.boot {
                continue;
            }
            let boundary = match outcome(&mut tx, item.copy).await? {
                Some(Disposition::Accepted { work, .. }) => work.period,
                Some(Disposition::Quarantined { period, .. }) => period,
                None => verified_period(*item)?,
            };
            if boundary == period {
                bodies.push(item.copy.body().to_vec());
            }
        }
        let rivals = sqlx::query_file!(
            "src/ingestion/tcp_custody/rivals.sql",
            tenant,
            device,
            i16::from(key.queue),
            i64::from(period),
            i64::from(key.sequence),
            i64::from(key.boot)
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| Withheld)?;
        if rivals.stale {
            return Err(Withheld);
        }
        let reason = if rivals.changed {
            Some(Reason::ChangedBody)
        } else if rivals.occupied || bodies.len() > 1 {
            Some(Reason::SequenceCollision)
        } else if claim.invalid_content() {
            Some(Reason::InvalidContent)
        } else {
            None
        };
        let result = if let Some(reason) = reason {
            if !allow_quarantine {
                return Err(Withheld);
            }
            if reason != Reason::InvalidContent {
                sqlx::query_file!(
                    "src/ingestion/tcp_custody/dispute.sql",
                    tenant,
                    device,
                    i16::from(key.queue),
                    i64::from(period),
                    i64::from(key.sequence),
                    &bodies
                )
                .execute(&mut *tx)
                .await
                .map_err(|_| Withheld)?;
            }
            quarantine(&mut tx, claim, period, reason).await?
        } else {
            let work = accept(&mut tx, copy, claim.proposal, period).await?;
            if let Some(evidence) = plan {
                evidence.append(&mut tx, copy, &work).await?;
            }
            Disposition::Accepted {
                digest: copy.digest(),
                work: Box::new(work),
            }
        };
        tx.commit().await.map_err(|_| Withheld)?;
        Ok(result)
    }
}

fn verified_period(claim: Claim<'_>) -> Result<u32, Withheld> {
    claim
        .proposal
        .period
        .filter(|p| *p <= claim.copy.identity().boot)
        .ok_or(Withheld)
}

async fn quarantine(
    db: &mut PgConnection,
    claim: Claim<'_>,
    period: u32,
    reason: Reason,
) -> Result<Disposition, Withheld> {
    let copy = claim.copy;
    let key = copy.identity();
    let code = match reason {
        Reason::ChangedBody => "changed_body",
        Reason::SequenceCollision => "sequence_collision",
        Reason::InvalidContent => "invalid_content",
    };
    let row = sqlx::query_file!(
        "src/ingestion/tcp_custody/quarantine.sql",
        copy.tenant().as_str(),
        copy.device().as_str(),
        i16::from(copy.packet_type()),
        i16::from(key.queue),
        i64::from(key.boot),
        i64::from(key.sequence),
        i64::from(period),
        copy.body(),
        claim.proposal.received_at.get(),
        code
    )
    .fetch_one(db)
    .await
    .map_err(|_| Withheld)?;
    Ok(Disposition::Quarantined {
        digest: copy.digest(),
        alert_id: row.copy_id,
        period,
        reason,
    })
}

async fn accept(
    db: &mut PgConnection,
    copy: RecordCopy<'_>,
    proposal: &Proposal,
    period: u32,
) -> Result<Acceptance, Withheld> {
    let key = copy.identity();
    let tenant = copy.tenant().as_str();
    let device = copy.device().as_str();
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
    .fetch_one(&mut *db)
    .await
    .map_err(|_| Withheld)?;

    Ok(Acceptance {
        work_id: row.copy_id,
        period,
        received_at: proposal.received_at,
        pin: proposal.pin.clone(),
    })
}
