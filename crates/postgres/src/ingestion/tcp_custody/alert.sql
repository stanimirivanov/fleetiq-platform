SELECT c.copy_id, c.period_boot, a.reason
FROM ingestion.tcp_record_copies c
JOIN ingestion.tcp_quarantine_alerts a USING (tenant_id, device_asset_id, copy_id)
WHERE c.tenant_id = $1 AND c.device_asset_id = $2
    AND c.major = 2 AND c.packet_type = $3
    AND c.receipt_digest = $4 AND c.body = $5 AND c.outcome = 'quarantined';
