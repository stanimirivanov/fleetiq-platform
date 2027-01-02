SELECT
    EXISTS (
        SELECT 1 FROM ingestion.tcp_record_copies
        WHERE tenant_id = $1 AND device_asset_id = $2 AND queue = $3
            AND sequence_number = $5 AND boot = $6 AND period_boot <> $4
        UNION ALL
        SELECT 1 FROM ingestion.tcp_disputed_claims
        WHERE tenant_id = $1 AND device_asset_id = $2 AND queue = $3
            AND sequence_number = $5 AND period_boot <> $4
            AND substring(body FROM 5 FOR 4) = substring(int8send($6) FROM 5 FOR 4)
    ) AS "stale!",
    EXISTS (
        SELECT 1 FROM ingestion.tcp_record_copies
        WHERE tenant_id = $1 AND device_asset_id = $2 AND queue = $3
            AND period_boot = $4 AND sequence_number = $5 AND boot = $6
    ) AS "changed!",
    EXISTS (
        SELECT 1 FROM ingestion.tcp_record_copies
        WHERE tenant_id = $1 AND device_asset_id = $2 AND queue = $3
            AND period_boot = $4 AND sequence_number = $5
        UNION ALL
        SELECT 1 FROM ingestion.tcp_disputed_claims
        WHERE tenant_id = $1 AND device_asset_id = $2 AND queue = $3
            AND period_boot = $4 AND sequence_number = $5
    ) AS "occupied!";
