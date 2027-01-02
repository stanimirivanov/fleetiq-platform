INSERT INTO ingestion.record_device_ids (tenant_id, device_asset_id, device_id)
VALUES ($1, $2, $3)
ON CONFLICT (device_id) DO NOTHING;
