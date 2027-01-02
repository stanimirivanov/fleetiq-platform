WITH original AS (
    INSERT INTO ingestion.tcp_record_copies (
        tenant_id, device_asset_id, major, packet_type, queue, boot,
        sequence_number, period_boot, body, outcome
    )
    VALUES ($1, $2, 2, $3, $4, $5, $6, $7, $8, 'quarantined')
    RETURNING tenant_id, device_asset_id, copy_id
)
INSERT INTO ingestion.tcp_quarantine_alerts (
    tenant_id, device_asset_id, copy_id, received_at_ms, reason
)
SELECT tenant_id, device_asset_id, copy_id, $9, $10 FROM original
RETURNING copy_id;
