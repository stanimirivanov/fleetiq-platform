INSERT INTO ingestion.tcp_session_owners AS o (
    tenant_id, device_asset_id, channel_id, revision, generation, active
)
VALUES ($1, $2, $3, $4, 1, TRUE)
ON CONFLICT (tenant_id, device_asset_id) DO UPDATE
SET channel_id = EXCLUDED.channel_id, revision = EXCLUDED.revision,
    generation = o.generation + 1, active = TRUE
RETURNING generation;
