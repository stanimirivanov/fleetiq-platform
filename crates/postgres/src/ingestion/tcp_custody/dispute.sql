INSERT INTO ingestion.tcp_disputed_claims
    (tenant_id, device_asset_id, queue, period_boot, sequence_number, body)
SELECT $1, $2, $3, $4, $5, unnest($6::bytea[])
UNION ALL
SELECT tenant_id, device_asset_id, queue, period_boot, sequence_number, body
FROM ingestion.tcp_record_copies
WHERE tenant_id = $1 AND device_asset_id = $2 AND queue = $3
    AND period_boot = $4 AND sequence_number = $5
ON CONFLICT DO NOTHING;
