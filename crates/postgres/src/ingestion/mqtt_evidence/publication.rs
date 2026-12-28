use super::{
    AdapterPermit, CanroverConnection, Denied, MqttAuthorizationError, Unavailable,
    adapter_transaction,
};
use fleetiq_ingestion::mqtt::canrover::Norm;
use serde_json::Value;
use sqlx::{Postgres, Transaction};

/// One bounded attempt. Drop on cancellation or any uncertain broker result.
/// The underlying work remains pending until the cursor transaction commits.
pub struct CanroverPublication<'a> {
    connection: &'a CanroverConnection,
    permit: AdapterPermit<'a>,
    id: i64,
    ordinal: i32,
    topic: String,
    body: Value,
}

impl std::fmt::Debug for CanroverPublication<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CanroverPublication")
            .finish_non_exhaustive()
    }
}

impl CanroverConnection {
    async fn owner(
        &self,
        permit: &AdapterPermit<'_>,
    ) -> Result<Transaction<'static, Postgres>, MqttAuthorizationError> {
        if permit.mapping() != self.mapping.as_ref() {
            return Err(Denied);
        }
        let mut tx = adapter_transaction(&self.writer.pool, permit).await?;
        let generation = sqlx::query_scalar!(
            r"
            SELECT generation
            FROM ingestion.mqtt_subscriber_evidence
            WHERE tenant_id = $1
                AND device_asset_id = $2
                AND state = 'subscribed' FOR SHARE
            ",
            self.writer.tenant.as_str(),
            self.writer.device.as_str()
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Unavailable)?;
        if generation != Some(self.writer.generation) {
            return Err(Denied);
        }
        Ok(tx)
    }

    /// Read the oldest unfinished ordinal in device commit order. A single
    /// commissioned sender may perform one exchange at a time.
    /// # Errors
    /// Refuse stale ownership, missing grants or inconsistent evidence.
    /// A blocked head must never let a later message pass.
    pub async fn pending<'a>(
        &'a self,
        permit: AdapterPermit<'a>,
    ) -> Result<Option<CanroverPublication<'a>>, MqttAuthorizationError> {
        let mapping = &self.mapping;
        let route = &mapping.route.route;
        let mut tx = self.owner(&permit).await?;
        let row = sqlx::query!(
            r#"
            WITH head AS (
                SELECT *,
                    coalesce(correction_rev, 1) AS rev
                FROM ingestion.canrover_publications
                WHERE tenant_id = $1
                    AND device_asset_id = $2
                    AND ordinal < message_count
                ORDER BY publication_id
                LIMIT 1
            )
            SELECT p.publication_id AS "id!",
                p.ordinal AS "ordinal!",
                coalesce(e.org, s.org) = $3
                AND coalesce(e.did, s.did) = $4
                AND coalesce(e.channel_id, s.channel_id) = $5
                AND coalesce(e.route_revision, s.route_revision) = $6
                AND coalesce(e.authority, s.authority) = $7
                AND coalesce(e.execution_sha256, s.execution_sha256) = $8 AS "matches?",
                coalesce(m.received_at_ms, p.event_start_ms) AS "start?",
                (
                    SELECT jsonb_build_object('src', min(a.clock_source), 'age', min(a.clock_age_seconds))
                    FROM ingestion.canrover_events a
                    WHERE a.tenant_id = e.tenant_id
                        AND a.device_asset_id = e.device_asset_id
                        AND a.org = e.org
                        AND a.did = e.did
                        AND a.channel_id = e.channel_id
                        AND a.route_revision = e.route_revision
                        AND a.authority = e.authority
                        AND a.anchor_m IS NOT NULL
                        AND a.ring_sequence = (o.body #>> '{tq,anchor_sequence}')::bigint
                        AND a.boot = CASE WHEN o.kind = 'tlm' THEN
                            e.boot
                        ELSE
                            coalesce((o.body #>> '{tq,anchor_boot}')::bigint, a.boot)
                        END
                    HAVING count(*) = 1) AS "anchor?",
                coalesce(o.body, CASE WHEN l.sq IS NOT NULL THEN
                        jsonb_build_object('mt', 'evt', 'k', l.event_key, 'sev', l.severity, 't', p.event_ms, 'src', 'dev', 'd', jsonb_build_object('ring', l.ring, 'sq', l.sq))
                    END) AS "body?"
            FROM head p
                LEFT JOIN ingestion.canrover_publication_messages o USING (tenant_id, message_id, ordinal, rev)
                LEFT JOIN ingestion.canrover_events e USING (tenant_id, device_asset_id, message_id)
                LEFT JOIN ingestion.accepted_messages m USING (tenant_id, device_asset_id, message_id)
                LEFT JOIN ingestion.canrover_snapshots s USING (tenant_id, device_asset_id, evidence_id)
                LEFT JOIN ingestion.canrover_loss_events l ON l.tenant_id = p.tenant_id
                    AND l.device_asset_id = p.device_asset_id
                    AND l.evidence_id = p.evidence_id
                    AND l.ring = p.ring
            "#,
            route.tenant_id.as_str(),
            route.device_asset_id.as_str(),
            &mapping.org,
            &mapping.device.client_id,
            route.channel_id.as_str(),
            i64::from(route.revision.get()),
            mapping.authority.as_str(),
            &fleetiq_protocol_sdk::replay_wire::replay_fingerprint()[..]
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Unavailable)?;
        tx.commit().await.map_err(|_| Unavailable)?;
        let Some(row) = row else { return Ok(None) };
        if row.matches != Some(true) {
            return Err(Denied);
        }
        let mut body = row.body.ok_or(Denied)?;
        let output = match body.get("mt").and_then(Value::as_str) {
            Some("tlm") => Norm::Telemetry,
            Some("alm") => Norm::Alarm,
            Some("evt") => Norm::Event,
            _ => return Err(Denied),
        };
        resolve_clock(&mut body, output, row.anchor, row.start)?;
        Ok(Some(CanroverPublication {
            connection: self,
            id: row.id,
            ordinal: row.ordinal,
            topic: permit.output_topic(output)?,
            permit,
            body,
        }))
    }
}

fn resolve_clock(
    body: &mut Value,
    output: Norm,
    anchor: Option<Value>,
    start: Option<i64>,
) -> Result<(), MqttAuthorizationError> {
    if output == Norm::Event {
        let received = start.ok_or(Denied)?;
        let hi = body.get("t").and_then(Value::as_i64).ok_or(Denied)?;
        if received > hi {
            return Err(Denied);
        }
        let lo = if received < 1_577_836_800_000 && body["k"] == "data.unknown_id" {
            hi
        } else {
            received
        };
        body.as_object_mut().ok_or(Denied)?.insert(
            "tq".into(),
            serde_json::json!({"src": "est", "lo": lo, "hi": hi}),
        );
    } else if body.pointer("/tq/anchor_sequence").is_some() {
        *body.get_mut("tq").ok_or(Denied)? = anchor.ok_or(Denied)?;
    }
    Ok(())
}

impl CanroverPublication<'_> {
    /// Exact permitted destination. Never derive it from a message.
    pub fn topic(&self) -> &str {
        &self.topic
    }

    /// Internal evidence for the trusted host's wire projection.
    pub const fn body(&self) -> &Value {
        &self.body
    }

    /// Advance only after a matching successful broker PUBACK. Lock the
    /// assignment and subscribed generation again through the outer commit.
    /// # Errors
    /// Deny superseded owners or ordinals. After an uncertain commit,
    /// read the head again on a newly authorized connection.
    pub async fn acknowledge(self) -> Result<(), MqttAuthorizationError> {
        let mut tx = self.connection.owner(&self.permit).await?;
        let updated = sqlx::query_scalar!(
            r"
            UPDATE
                ingestion.canrover_publications
            SET ordinal = ordinal + 1
            WHERE tenant_id = $1
                AND device_asset_id = $2
                AND publication_id = $3
                AND ordinal = $4
                AND ordinal < message_count
            RETURNING ordinal
            ",
            self.connection.writer.tenant.as_str(),
            self.connection.writer.device.as_str(),
            self.id,
            self.ordinal
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Unavailable)?;
        if updated != Some(self.ordinal + 1) {
            return Err(Denied);
        }
        tx.commit().await.map_err(|_| Unavailable)
    }
}
