SELECT h.revision
FROM ingestion.record_route_heads h
JOIN ingestion.record_device_grants g USING (tenant_id, device_asset_id, channel_id, revision)
JOIN ingestion.record_route_revisions r USING (tenant_id, device_asset_id, channel_id, revision)
JOIN ingestion.record_admissions a USING (tenant_id, admission_id)
JOIN metadata.tenants t USING (tenant_id)
JOIN metadata.communication_devices d USING (tenant_id, device_asset_id)
WHERE t.is_active AND h.tenant_id = $1 AND h.device_asset_id = $2
    AND h.channel_id = $3 AND h.revision = $4 AND g.device_id = $5
    AND a.protocol_package_id = $6 AND a.protocol_package_version = $7
    AND a.artifact_sha256 = $8 AND a.execution = $9
    AND a.wit_world = $10 AND a.policy_version = $11
FOR SHARE OF t, h, g, d;
