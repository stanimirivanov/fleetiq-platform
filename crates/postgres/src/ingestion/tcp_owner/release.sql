UPDATE ingestion.tcp_session_owners SET active = FALSE
WHERE tenant_id = $1 AND device_asset_id = $2 AND generation = $3 AND active;
