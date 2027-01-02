SELECT generation
FROM ingestion.tcp_session_owners
WHERE tenant_id = $1 AND device_asset_id = $2 AND channel_id = $3
    AND revision = $4 AND generation = $5 AND active
FOR SHARE;
