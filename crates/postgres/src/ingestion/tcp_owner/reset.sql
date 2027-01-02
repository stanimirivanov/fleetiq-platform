INSERT INTO ingestion.tcp_queue_resets (tenant_id, device_asset_id, queue, boot, reason, status)
VALUES ($1, $2, $3, $4, $5, $6)
ON CONFLICT (tenant_id, device_asset_id, queue, boot, reason, status) DO NOTHING;
