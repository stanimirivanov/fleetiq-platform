SELECT status FROM ingestion.tcp_queue_resets
WHERE tenant_id = $1 AND device_asset_id = $2 AND queue = $3
  AND boot = $4 AND reason = $5 AND status = $6
  AND (status = 1 OR NOT EXISTS (
      SELECT 1 FROM ingestion.queue_boundaries
      WHERE tenant_id = $1 AND device_asset_id = $2 AND queue = $3 AND boot > $4
  ));
