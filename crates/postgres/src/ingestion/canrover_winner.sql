SELECT m.payload AS "payload!",
    m.received_at_ms AS "received!",
    e.history AS "history?",
    (e.requires_work IS NULL) AS "batch?",
    e.qos AS "qos!",
    e.device_alarm AS "device_alarm?",
    e.report_ring AS "report_ring?",
    e.drop_from AS "drop_from?",
    e.drop_to AS "drop_to?",
    e.drop_records AS "drop_records?",
    e.drop_stuck AS "drop_stuck?",
    e.clock_source AS "clock_source?",
    e.source_ms AS "source_ms?",
    e.clock_age_seconds AS "clock_age_seconds?",
    e.anchor_m AS "anchor_m?",
    e.anchor_t AS "anchor_t?",
    e.published_at_ms AS "published_at_ms?",
    e.execution_sha256 AS "execution?",
    e.stable_bytes AS "stable!",
    e.topic AS "topic!",
    e.outcome AS "reason!"
FROM ingestion.canrover_events e
    JOIN ingestion.accepted_messages m USING (tenant_id, message_id, device_asset_id)
    LEFT JOIN ingestion.canrover_application_work w USING (tenant_id, message_id)
    LEFT JOIN ingestion.canrover_normalisations n USING (tenant_id, message_id)
WHERE e.tenant_id = $1
    AND e.message_id = $2
    AND e.device_asset_id = $3
    AND e.channel_id = $4
    AND e.route_revision = $5
    AND e.authority = $6
    AND e.org = $7
    AND e.did = $8
    AND e.boot = $9
    AND e.ring_sequence = $10
    AND e.ring = $11
    AND ((e.requires_work IS NULL
            AND w.message_id IS NULL)
        OR (e.requires_work
            AND w.status = 'pending'))
    AND (e.normalisation_id IS NULL
        OR (n.message_count = (
                SELECT count(*)
                FROM ingestion.canrover_outbox o
                WHERE o.tenant_id = e.tenant_id
                    AND o.message_id = e.message_id)
                AND (e.requires_work IS NULL) = (n.revision IS NOT NULL)))
    AND e.outcome = 'accepted'
    AND e.execution_policy = 1
    AND m.protocol_package_id = 'canrover.fms'
    AND m.protocol_package_version = '1'
UNION ALL
SELECT q.payload,
    q.received_at_ms,
    NULL,
    NULL,
    q.qos,
    NULL,
    NULL,
    NULL,
    NULL,
    NULL,
    NULL,
    NULL,
    NULL,
    NULL,
    NULL,
    NULL,
    NULL,
    NULL,
    q.stable_bytes,
    q.topic,
    q.reason
FROM ingestion.canrover_quarantine q
    JOIN ingestion.canrover_operator_alerts a USING (tenant_id, delivery_id)
WHERE q.tenant_id = $1
    AND q.first_message_id = $2
    AND q.device_asset_id = $3
    AND q.channel_id = $4
    AND q.route_revision = $5
    AND q.authority = $6
    AND q.org = $7
    AND q.did = $8
    AND q.boot = $9
    AND q.ring_sequence = $10
    AND q.ring = $11
    AND a.status = 'pending'
    AND NOT EXISTS (
        SELECT 1
        FROM ingestion.accepted_messages
        WHERE tenant_id = $1
            AND message_id = $2)
