SELECT h.revision, a.protocol_package_id, a.protocol_package_version, a.artifact_sha256,
    a.wit_world, a.policy_version, a.execution
FROM ingestion.record_route_heads h
JOIN ingestion.record_device_grants g USING (tenant_id, device_asset_id, channel_id, revision)
JOIN ingestion.record_route_revisions r USING (tenant_id, device_asset_id, channel_id, revision)
JOIN ingestion.record_admissions a USING (tenant_id, admission_id)
JOIN metadata.tenants t USING (tenant_id)
JOIN metadata.communication_devices d USING (tenant_id, device_asset_id)
WHERE t.is_active AND h.tenant_id = $1 AND h.device_asset_id = $2
    AND h.channel_id = $3 AND g.device_id = $4;
