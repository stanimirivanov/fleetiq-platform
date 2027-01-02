SELECT copy_id, body, receipt_digest, route_revision, reader
FROM ingestion.tcp_record_copies
JOIN ingestion.tcp_pending_interpretations USING (tenant_id, device_asset_id, copy_id)
WHERE sequence_number = 42;
