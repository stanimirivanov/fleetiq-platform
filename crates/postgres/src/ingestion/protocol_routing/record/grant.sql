-- The route head is locked. Exact retries retain first actor and time.
WITH granted AS (
    INSERT INTO ingestion.record_device_grants (
        tenant_id, device_asset_id, channel_id, revision, device_id, actor_id, granted_at_ms
    )
    SELECT tenant_id, device_asset_id, $3, $4, device_id, $6, $7
    FROM ingestion.record_device_ids
    WHERE tenant_id = $1 AND device_asset_id = $2 AND device_id = $5
    ON CONFLICT DO NOTHING
    RETURNING revision
)
SELECT revision FROM granted
UNION ALL
SELECT revision FROM ingestion.record_device_grants
WHERE tenant_id = $1 AND device_asset_id = $2 AND channel_id = $3
    AND revision = $4 AND device_id = $5;
