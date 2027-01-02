SELECT body
FROM ingestion.tcp_record_copies
JOIN ingestion.tcp_pending_interpretations USING (tenant_id, device_asset_id, copy_id)
WHERE queue = 0
ORDER BY copy_id;
