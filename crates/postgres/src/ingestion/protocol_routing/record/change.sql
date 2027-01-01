UPDATE ingestion.record_route_heads SET revision = revision + 1
WHERE tenant_id = $1 AND device_asset_id = $2 AND channel_id = $3
    AND revision = $4 AND revision < 4294967295
RETURNING revision;
