SELECT queue AS "queue!", period AS "period?"
FROM ingestion.tcp_snapshot_periods
WHERE tenant_id = $1 AND device_asset_id = $2;
