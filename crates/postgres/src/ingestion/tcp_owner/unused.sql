SELECT generation
FROM ingestion.tcp_session_owners
WHERE tenant_id = $1 AND device_asset_id = $2;
