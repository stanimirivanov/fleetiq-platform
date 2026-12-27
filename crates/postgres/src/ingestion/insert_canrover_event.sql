WITH event AS (
    INSERT INTO ingestion.canrover_events (
        tenant_id,
        message_id,
        device_asset_id,
        channel_id,
        route_revision,
        authority,
        org,
        did,
        ring,
        boot,
        ring_sequence,
        topic,
        qos,
        history,
        stable_bytes,
        execution_policy,
        execution_sha256,
        device_alarm,
        report_ring,
        drop_from,
        drop_to,
        drop_records,
        drop_stuck,
        clock_source,
        source_ms,
        clock_age_seconds,
        anchor_m,
        anchor_t,
        published_at_ms,
        requires_work,
        normalisation_id,
        outcome)
    VALUES (
        $1,
        $2,
        $3,
        $4,
        $5,
        $6,
        $7,
        $8,
        $15,
        $9,
        $10,
        $11,
        $29,
        $12,
        $13,
        1,
        $14,
        $16,
        $17,
        $18,
        $19,
        $20,
        $21,
        $22,
        $23,
        $24,
        $25,
        $26,
        $27,
        CASE WHEN $28 THEN
            NULL
        ELSE
            TRUE
        END,
        $30,
        'accepted')
RETURNING tenant_id,
    message_id,
    requires_work IS NULL AS batch
),
WORK AS (
    INSERT INTO ingestion.canrover_application_work (
        tenant_id,
        message_id,
        status)
    SELECT tenant_id,
        message_id,
        'pending'
    FROM event
    WHERE NOT batch
    RETURNING tenant_id,
        message_id
)
SELECT e.message_id
FROM event e
    LEFT JOIN WORK w USING (tenant_id, message_id)
WHERE e.batch = $28
    AND (e.batch
        OR w.message_id IS NOT NULL)
