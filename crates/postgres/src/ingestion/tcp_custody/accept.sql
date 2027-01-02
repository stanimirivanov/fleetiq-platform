-- A deferred reverse FK also rejects any copy without its required work.
WITH original AS (
    INSERT INTO ingestion.tcp_record_copies (
        tenant_id, device_asset_id, major, packet_type, queue, boot,
        sequence_number, period_boot, body, outcome
    )
    VALUES ($1, $2, 2, $3, $4, $5, $6, $7, $8, 'accepted')
    RETURNING tenant_id, device_asset_id, copy_id
)
INSERT INTO ingestion.tcp_pending_interpretations (
    tenant_id, device_asset_id, copy_id, received_at_ms, channel_id, route_revision, reader
)
SELECT tenant_id, device_asset_id, copy_id, $9, $10, $11, $12
FROM original
RETURNING copy_id;
