SELECT h.revision
FROM ingestion.record_route_heads h
JOIN ingestion.record_route_revisions r USING (tenant_id, device_asset_id, channel_id, revision)
WHERE h.tenant_id = $1 AND h.device_asset_id = $2 AND h.channel_id = $3
    AND h.revision = $4 AND r.admission_id IS NOT NULL
FOR UPDATE OF h;
