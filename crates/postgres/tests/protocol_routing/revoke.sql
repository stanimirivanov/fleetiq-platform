UPDATE ingestion.record_route_heads SET revision = revision + 1
WHERE tenant_id = 'tenant-a' AND device_asset_id = 'device-a' AND channel_id = 'tcp-a';
INSERT INTO ingestion.record_route_revisions (
    tenant_id, device_asset_id, channel_id, revision, admission_id, actor_id, recorded_at_ms
)
VALUES ('tenant-a', 'device-a', 'tcp-a', 2, NULL, 'operator-a', 43);
