WITH latest AS (
    SELECT generation, boot, connection
    FROM ingestion.tcp_snapshots
    WHERE tenant_id = $1 AND device_asset_id = $2
    ORDER BY boot DESC, connection DESC LIMIT 1
)
INSERT INTO ingestion.tcp_snapshots (
    tenant_id, device_asset_id, generation, boot, connection, kind, revision, body, facts
)
SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9
WHERE NOT EXISTS (
    SELECT 1 FROM latest
    WHERE CASE WHEN generation = $3 THEN (boot, connection) <> ($4, $5)
               ELSE (boot, connection) >= ($4, $5) END
) AND NOT EXISTS (
    SELECT 1 FROM ingestion.tcp_snapshots
    WHERE tenant_id = $1 AND device_asset_id = $2 AND kind = $6
        AND boot = $4 AND connection = $5 AND revision >= $7
);
