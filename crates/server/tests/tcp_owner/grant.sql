INSERT INTO ingestion.record_route_heads (tenant_id, device_asset_id, channel_id, revision)
VALUES ('tenant-a', 'device-a', 'bench', 0);
UPDATE ingestion.record_route_heads SET revision = 1;
INSERT INTO ingestion.record_route_revisions (
    tenant_id, device_asset_id, channel_id, revision, admission_id, actor_id, recorded_at_ms
)
SELECT tenant_id, 'device-a', 'bench', 1, admission_id, actor_id, 1
FROM ingestion.record_admissions;
INSERT INTO ingestion.record_device_ids (tenant_id, device_asset_id, device_id)
VALUES ('tenant-a', 'device-a', 'CR1-000017');
INSERT INTO ingestion.record_device_grants (
    tenant_id, device_asset_id, channel_id, revision, device_id, actor_id, granted_at_ms
)
VALUES ('tenant-a', 'device-a', 'bench', 1, 'CR1-000017', 'operator-a', 1);
