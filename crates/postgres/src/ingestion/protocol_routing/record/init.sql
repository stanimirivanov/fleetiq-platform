INSERT INTO ingestion.record_route_heads (tenant_id, device_asset_id, channel_id, revision)
SELECT tenant_id, device_asset_id, $3, 0
FROM metadata.communication_devices
WHERE tenant_id = $1 AND device_asset_id = $2
ON CONFLICT DO NOTHING;
