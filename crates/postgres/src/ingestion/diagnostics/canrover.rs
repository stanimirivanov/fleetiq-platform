use super::{PostgresIngestionDiagnostics, PostgresRepositoryError, classify_database_error};
use crate::{error::corrupt, ingestion::BootOutcome};
use fleetiq_domain::{AssetId, TenantId};
use fleetiq_ingestion::{
    canrover_diagnostics::{
        Acceptance, Application, CanroverDiagnostics, CanroverDiagnosticsRepository, Disposition,
        DropReport, OutboxHead, Quarantine, Receipt, Record, SAMPLE_LIMIT, Sample, SequenceCheck,
        Source, Status,
    },
    mqtt::canrover::Ring,
};

impl CanroverDiagnosticsRepository for PostgresIngestionDiagnostics {
    type Error = PostgresRepositoryError;

    async fn canrover_snapshot(
        &self,
        tenant: &TenantId,
        device: &AssetId,
    ) -> Result<Option<CanroverDiagnostics>, Self::Error> {
        let Some((mut tx, observed_at_ms)) = self.device_snapshot(tenant, device).await? else {
            return Ok(None);
        };
        let adapter = super::super::mqtt_evidence::read(&mut tx, tenant, device).await?;
        let scope = Scope {
            tenant: tenant.as_str(),
            device: device.as_str(),
            limit: i64::try_from(SAMPLE_LIMIT + 1).map_err(|_| invalid())?,
        };
        let records = scope.records(&mut tx).await?;
        let quarantines = scope.quarantines(&mut tx).await?;
        let receipts = scope.receipts(&mut tx).await?;
        let checks = scope.checks(&mut tx).await?;
        let status = scope.status(&mut tx).await?;
        let outbox_head = scope.outbox_head(&mut tx).await?;
        tx.commit().await.map_err(classify_database_error)?;
        Ok(Some(CanroverDiagnostics {
            observed_at_ms,
            adapter,
            records,
            quarantines,
            receipts,
            checks,
            status,
            outbox_head,
        }))
    }
}

fn invalid() -> PostgresRepositoryError {
    PostgresRepositoryError::CorruptData {
        field: "canrover_diagnostics",
        message: "inconsistent evidence".into(),
    }
}

fn ring(value: &str) -> Result<Ring, PostgresRepositoryError> {
    match value {
        "e" => Ok(Ring::Event),
        "t" => Ok(Ring::Telemetry),
        _ => Err(invalid()),
    }
}

fn number(n: i64) -> Result<u32, PostgresRepositoryError> {
    u32::try_from(n).map_err(|_| invalid())
}

fn position(queue: &str, boot: i64, sequence: i64) -> Result<Record, PostgresRepositoryError> {
    Ok(Record {
        ring: ring(queue)?,
        boot: number(boot)?,
        sequence: number(sequence)?,
    })
}

fn sample<T, R>(
    rows: Vec<R>,
    convert: impl Fn(R) -> Result<T, PostgresRepositoryError>,
) -> Result<Sample<T>, PostgresRepositoryError> {
    Ok(Sample {
        truncated: rows.len() > SAMPLE_LIMIT,
        items: rows
            .into_iter()
            .take(SAMPLE_LIMIT)
            .map(convert)
            .collect::<Result<_, _>>()?,
    })
}

struct Scope<'a> {
    tenant: &'a str,
    device: &'a str,
    limit: i64,
}

impl Scope<'_> {
    async fn records(
        &self,
        db: &mut sqlx::PgConnection,
    ) -> Result<Sample<Option<Acceptance>>, PostgresRepositoryError> {
        let rows = sqlx::query!(
            r#"
            WITH recent AS MATERIALIZED (
                SELECT tenant_id,
                    device_asset_id,
                    message_id,
                    received_at_ms
                FROM ingestion.accepted_messages
                WHERE tenant_id = $1
                    AND device_asset_id = $2
                    AND protocol_package_id = 'canrover.fms'
                    AND protocol_package_version = '1'
                ORDER BY received_at_ms DESC,
                    message_id DESC
                LIMIT $3
            )
            SELECT e.ring AS "ring?",
                e.boot AS "boot?",
                e.ring_sequence AS "ring_sequence?",
                m.received_at_ms AS "received_at_ms!",
                e.qos AS "qos?",
                e.topic LIKE '%/recover' AS "recovery?",
                e.requires_work,
                e.report_ring,
                e.drop_from,
                e.drop_to,
                e.drop_records,
                e.drop_stuck,
                p.generation AS "generation?",
                p.available_at > transaction_timestamp() AS "leased?"
            FROM recent m
                LEFT JOIN ingestion.canrover_events e USING (tenant_id, device_asset_id, message_id)
                LEFT JOIN ingestion.canrover_application_progress p USING (tenant_id, message_id)
            ORDER BY m.received_at_ms DESC,
                m.message_id DESC
            "#,
            self.tenant,
            self.device,
            self.limit
        )
        .fetch_all(db)
        .await
        .map_err(classify_database_error)?;
        sample(rows, |row| {
            let Some(queue) = row.ring else {
                return Ok(None);
            };
            let application = match (row.requires_work, row.generation, row.leased) {
                (None, None, None) => None,
                (Some(true), Some(0), _) => Some(Application::Queued),
                (Some(true), Some(_), Some(true)) => Some(Application::Leased),
                (Some(true), Some(_), Some(false)) => Some(Application::Expired),
                (Some(true), Some(_), None) => Some(Application::Completed),
                _ => return Err(invalid()),
            };
            Ok(Some(Acceptance {
                record: position(
                    &queue,
                    row.boot.ok_or_else(invalid)?,
                    row.ring_sequence.ok_or_else(invalid)?,
                )?,
                received_at_ms: row.received_at_ms,
                live_copy: row.qos.ok_or_else(invalid)? == 0,
                recovery: row.recovery.ok_or_else(invalid)?,
                application,
                drop: if let Some(first) = row.drop_from {
                    Some(DropReport {
                        ring: ring(row.report_ring.as_deref().ok_or_else(invalid)?)?,
                        first: number(first)?,
                        last: number(row.drop_to.ok_or_else(invalid)?)?,
                        records: number(row.drop_records.ok_or_else(invalid)?)?,
                        stuck: number(row.drop_stuck.ok_or_else(invalid)?)?,
                    })
                } else {
                    None
                },
            }))
        })
    }

    async fn quarantines(
        &self,
        db: &mut sqlx::PgConnection,
    ) -> Result<Sample<Quarantine>, PostgresRepositoryError> {
        let rows = sqlx::query!(
            r#"
            WITH recent AS MATERIALIZED (
                SELECT tenant_id,
                    delivery_id,
                    message_id,
                    ring,
                    boot,
                    ring_sequence,
                    received_at_ms,
                    qos,
                    topic LIKE '%/recover' AS recovery,
                    CASE WHEN message_id IS NULL THEN
                        'unverified'
                    WHEN first_message_id IS NOT NULL
                        AND reason <> 'stored' THEN
                        'first'
                    ELSE
                        reason
                    END AS disposition
                FROM ingestion.canrover_quarantine
                WHERE tenant_id = $1
                    AND device_asset_id = $2
                ORDER BY received_at_ms DESC,
                    delivery_id DESC
                LIMIT $3
            )
            SELECT q.ring,
                q.boot,
                q.ring_sequence,
                q.received_at_ms AS "received_at_ms!",
                q.qos AS "qos!",
                q.recovery AS "recovery!",
                q.disposition AS "disposition!",
                o.outcome AS "winner?"
            FROM recent q
                LEFT JOIN ingestion.canrover_outcomes o USING (tenant_id, message_id)
            ORDER BY q.received_at_ms DESC,
                q.delivery_id DESC
            "#,
            self.tenant,
            self.device,
            self.limit
        )
        .fetch_all(db)
        .await
        .map_err(classify_database_error)?;
        sample(rows, |row| {
            const FIELD: &str = "ingestion.canrover_outcomes.outcome";
            let winner = row
                .winner
                .as_deref()
                .map(|name| BootOutcome::from_persisted(name, FIELD))
                .transpose()?;
            let record = || {
                position(
                    row.ring.as_deref().ok_or_else(|| {
                        corrupt("ingestion.canrover_quarantine.ring", "missing ring")
                    })?,
                    row.boot.ok_or_else(|| {
                        corrupt("ingestion.canrover_quarantine.boot", "missing boot")
                    })?,
                    row.ring_sequence.ok_or_else(|| {
                        corrupt(
                            "ingestion.canrover_quarantine.ring_sequence",
                            "missing sequence",
                        )
                    })?,
                )
            };
            let disposition = match (row.disposition.as_str(), winner) {
                ("unverified", None) => Disposition::Unverified,
                ("first", Some(BootOutcome::Quarantined)) => Disposition::First(record()?),
                ("stored", Some(BootOutcome::Quarantined)) => Disposition::Stored(record()?),
                ("repeat", Some(BootOutcome::Quarantined)) => Disposition::Repeat(record()?),
                ("conflict", Some(original)) => Disposition::Conflict {
                    record: record()?,
                    accepted_winner: original == BootOutcome::Accepted,
                },
                _ => return Err(corrupt(FIELD, "inconsistent quarantine winner")),
            };
            Ok(Quarantine {
                received_at_ms: row.received_at_ms,
                live_copy: row.qos == 0,
                recovery: row.recovery,
                disposition,
            })
        })
    }
    async fn receipts(
        &self,
        db: &mut sqlx::PgConnection,
    ) -> Result<Sample<Receipt>, PostgresRepositoryError> {
        let rows = sqlx::query!(
            r"
            SELECT ring,
                boot,
                ring_sequence,
                outcome,
                received_at_ms,
                recovery,
                latency_ms
            FROM ingestion.canrover_receipt_timings
            WHERE tenant_id = $1
                AND device_asset_id = $2
            ORDER BY observation_id DESC
            LIMIT $3
            ",
            self.tenant,
            self.device,
            self.limit
        )
        .fetch_all(db)
        .await
        .map_err(classify_database_error)?;
        sample(rows, |row| {
            Ok(Receipt {
                record: position(&row.ring, row.boot, row.ring_sequence)?,
                received_at_ms: row.received_at_ms,
                accepted: BootOutcome::from_persisted(
                    &row.outcome,
                    "ingestion.canrover_receipt_timings.outcome",
                )? == BootOutcome::Accepted,
                recovery: row.recovery,
                latency_ms: u32::try_from(row.latency_ms).map_err(|_| {
                    corrupt(
                        "ingestion.canrover_receipt_timings.latency_ms",
                        "invalid receipt latency",
                    )
                })?,
            })
        })
    }
    async fn status(
        &self,
        db: &mut sqlx::PgConnection,
    ) -> Result<Option<Status>, PostgresRepositoryError> {
        let row = sqlx::query!(
            r#"
            SELECT received_at_ms,
                advanced,
                stuck_since_ms,
                heartbeat_seconds AS "heartbeat!"
            FROM ingestion.canrover_snapshots
            WHERE tenant_id = $1
                AND device_asset_id = $2
                AND heartbeat_seconds IS NOT NULL
            ORDER BY evidence_id DESC
            LIMIT 1
            "#,
            self.tenant,
            self.device
        )
        .fetch_optional(db)
        .await
        .map_err(classify_database_error)?;
        Ok(row.map(|row| Status {
            received_at_ms: row.received_at_ms,
            advanced: row.advanced,
            queue_stuck_since_ms: row.stuck_since_ms,
            expires_at_ms: row
                .received_at_ms
                .checked_add(i64::from(row.heartbeat) * 2_000),
        }))
    }

    async fn checks(
        &self,
        db: &mut sqlx::PgConnection,
    ) -> Result<Sample<SequenceCheck>, PostgresRepositoryError> {
        let rows = sqlx::query!(
            r#"
            WITH recent AS MATERIALIZED (
                SELECT tenant_id,
                    device_asset_id,
                    evidence_id,
                    ring,
                    boot,
                    epoch_boot,
                    oldest,
                    next_sequence,
                    checked_until,
                    drop_from,
                    drop_to,
                    lost
                FROM ingestion.canrover_sequence_checks
                WHERE tenant_id = $1
                    AND device_asset_id = $2
                ORDER BY evidence_id DESC,
                    ring
                LIMIT $3
            )
            SELECT s.received_at_ms,
                c.ring AS "ring!",
                c.boot AS "boot!",
                c.epoch_boot AS "epoch_boot!",
                c.oldest AS "oldest!",
                c.next_sequence AS "next_sequence!",
                c.checked_until AS "checked_until!",
                c.drop_from,
                c.drop_to,
                p.event_ms AS "loss_event_ms?",
                to_jsonb (ARRAY (
                        SELECT ARRAY[lower(span), upper(span) - 1] FROM unnest(c.lost) AS span LIMIT 65)) AS "lost!: sqlx::types::Json<Vec<[u32; 2]>>"
            FROM recent c
                JOIN ingestion.canrover_snapshots s USING (tenant_id, device_asset_id, evidence_id)
                LEFT JOIN ingestion.canrover_publications p USING (tenant_id, device_asset_id, evidence_id, ring)
            ORDER BY c.evidence_id DESC,
                c.ring
            "#,
            self.tenant,
            self.device,
            self.limit
        )
        .fetch_all(db)
        .await
        .map_err(classify_database_error)?;
        sample(rows, |row| {
            if row.lost.len() > 64 {
                return Err(corrupt(
                    "ingestion.canrover_sequence_checks.lost",
                    "excess loss ranges",
                ));
            }
            if row.lost.is_empty() != row.loss_event_ms.is_none() {
                return Err(corrupt(
                    "ingestion.canrover_publications.event_ms",
                    "inconsistent loss clock",
                ));
            }
            Ok(SequenceCheck {
                received_at_ms: row.received_at_ms,
                ring: ring(&row.ring)?,
                boot: number(row.boot)?,
                epoch_boot: number(row.epoch_boot)?,
                oldest: number(row.oldest)?,
                next: number(row.next_sequence)?,
                checked_until: number(row.checked_until)?,
                open_drop: match (row.drop_from, row.drop_to) {
                    (Some(first), Some(last)) => Some([number(first)?, number(last)?]),
                    (None, None) => None,
                    _ => return Err(invalid()),
                },
                lost: row.lost.0,
                loss_event_ms: row.loss_event_ms,
            })
        })
    }

    async fn outbox_head(
        &self,
        db: &mut sqlx::PgConnection,
    ) -> Result<Option<OutboxHead>, PostgresRepositoryError> {
        let row = sqlx::query!(
            r#"
            WITH head AS MATERIALIZED (
                SELECT tenant_id,
                    device_asset_id,
                    message_id,
                    evidence_id,
                    ring,
                    event_ms,
                    correction_rev,
                    ordinal,
                    message_count,
                    enqueued_at
                FROM ingestion.canrover_publications
                WHERE tenant_id = $1
                    AND device_asset_id = $2
                    AND ordinal < message_count
                ORDER BY publication_id
                LIMIT 1
            )
            SELECT p.ordinal AS "acknowledged!",
                p.message_count AS "total!",
                p.ring AS loss_ring,
                p.event_ms AS loss_event_ms,
                e.ring AS "ring?",
                e.boot AS "boot?",
                e.ring_sequence AS "sequence?",
                CASE WHEN e.requires_work IS NULL THEN
                    coalesce(p.correction_rev, 1)
                END AS revision,
                coalesce(m.received_at_ms, s.received_at_ms) AS "received!",
                CASE WHEN p.enqueued_at BETWEEN 'epoch' AND transaction_timestamp() THEN
                    floor(extract(epoch FROM transaction_timestamp() - p.enqueued_at) * 1000)::bigint
                END AS age_ms
            FROM head p
                LEFT JOIN ingestion.canrover_events e USING (tenant_id, device_asset_id, message_id)
                LEFT JOIN ingestion.accepted_messages m USING (tenant_id, device_asset_id, message_id)
                LEFT JOIN ingestion.canrover_snapshots s USING (tenant_id, device_asset_id, evidence_id)
            "#,
            self.tenant,
            self.device
        )
        .fetch_optional(db)
        .await
        .map_err(classify_database_error)?;
        row.map(|row| {
            let source = match (row.loss_ring, row.loss_event_ms) {
                (Some(queue), Some(clock)) => Source::Loss(ring(&queue)?, clock),
                (None, None) => Source::Turn(
                    position(
                        row.ring.as_deref().ok_or_else(invalid)?,
                        row.boot.ok_or_else(invalid)?,
                        row.sequence.ok_or_else(invalid)?,
                    )?,
                    row.revision,
                ),
                _ => {
                    return Err(corrupt(
                        "ingestion.canrover_publications.event_ms",
                        "inconsistent loss clock",
                    ));
                }
            };
            Ok(OutboxHead {
                source,
                received_at_ms: row.received,
                age_ms: row.age_ms,
                acknowledged: row.acknowledged,
                total: row.total,
            })
        })
        .transpose()
    }
}
