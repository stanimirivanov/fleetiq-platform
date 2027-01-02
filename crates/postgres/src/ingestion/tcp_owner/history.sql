SELECT
    (SELECT max(boot) FROM ingestion.queue_boundaries
     WHERE tenant_id = $1 AND device_asset_id = $2 AND queue = $3) AS latest,
    (SELECT reason FROM ingestion.tcp_queue_resets
     WHERE tenant_id = $1 AND device_asset_id = $2 AND queue = $3
       AND boot = $4 AND status = 0) AS reason,
    EXISTS (
        SELECT 1 FROM ingestion.tcp_record_copies
        WHERE tenant_id = $1 AND device_asset_id = $2 AND queue = $3 AND boot >= $5
        UNION ALL
        SELECT 1 FROM ingestion.tcp_disputed_claims
        WHERE tenant_id = $1 AND device_asset_id = $2 AND queue = $3
          AND substring(body FROM 5 FOR 4) >= substring(int8send($5) FROM 5 FOR 4)
        UNION ALL
        SELECT 1 FROM ingestion.canrover_events
        WHERE tenant_id = $1 AND device_asset_id = $2
          AND ring = CASE $3 WHEN 0 THEN 'e' ELSE 't' END AND boot >= $5
        UNION ALL
        SELECT 1 FROM ingestion.canrover_quarantine
        WHERE tenant_id = $1 AND device_asset_id = $2 AND first_message_id IS NOT NULL
          AND ring = CASE $3 WHEN 0 THEN 'e' ELSE 't' END AND boot >= $5
    ) AS "overlap!";
