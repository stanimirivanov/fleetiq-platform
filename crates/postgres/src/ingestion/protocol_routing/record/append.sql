INSERT INTO ingestion.record_route_revisions (
    tenant_id, device_asset_id, channel_id, revision, admission_id, actor_id, recorded_at_ms
)
VALUES ($1, $2, $3, $4, $5, $6, $7);
