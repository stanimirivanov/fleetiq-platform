SELECT c.copy_id, c.period_boot, w.received_at_ms, w.channel_id, w.route_revision,
    w.reader AS "reader!: sqlx::types::Json<RecordPins>"
FROM ingestion.tcp_record_copies AS c
JOIN ingestion.tcp_pending_interpretations AS w USING (tenant_id, device_asset_id, copy_id)
WHERE c.tenant_id = $1 AND c.device_asset_id = $2
    AND c.major = 2 AND c.packet_type = $3
    AND c.receipt_digest = $4 AND c.body = $5 AND c.outcome = 'accepted';
