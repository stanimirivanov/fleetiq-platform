SELECT received_at_ms, base_ms::bigint, utc_ms::bigint, conflicting_anchors
FROM ingestion.tcp_record_times
WHERE tenant_id = 'tenant-a' AND device_asset_id = 'device-a' AND queue = 0 AND sequence_number = 0;
