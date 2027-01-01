SELECT revision FROM ingestion.record_route_heads
WHERE tenant_id = $1 AND device_asset_id = $2 AND channel_id = $3;
