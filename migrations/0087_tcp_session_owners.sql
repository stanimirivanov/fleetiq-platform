-- Empty table, no rewrite or backfill. The FK briefly locks the grants table.
-- Stop all listeners before rollback. Never truncate or rewind generations.
CREATE TABLE ingestion.tcp_session_owners (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    channel_id TEXT NOT NULL,
    revision BIGINT NOT NULL,
    generation BIGINT NOT NULL CHECK (generation > 0),
    active BOOLEAN NOT NULL,
    PRIMARY KEY (tenant_id, device_asset_id),
    FOREIGN KEY (tenant_id, device_asset_id, channel_id, revision)
        REFERENCES ingestion.record_device_grants (tenant_id, device_asset_id, channel_id, revision)
);
COMMENT ON TABLE ingestion.tcp_session_owners IS 'Latest authorized socket per tenant and canonical device. Retain the high-water mark after disconnect. Always recheck the grant and live head.';
COMMENT ON COLUMN ingestion.tcp_session_owners.generation IS 'Increases on each successful acquisition across all channels. Scopes transient attempts and stages, never record identity.';
