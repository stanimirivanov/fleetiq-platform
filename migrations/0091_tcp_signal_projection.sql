-- Additive synthetic handoff. Brief FK locks, no rewrite or backfill.
-- Stop bench publishing before rollback and retain the progress ledger.
CREATE TABLE ingestion.tcp_signal_projections (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    copy_id BIGINT NOT NULL,
    revision INTEGER NOT NULL,
    message_id TEXT NOT NULL,
    protocol_package_id TEXT NOT NULL,
    protocol_package_version TEXT NOT NULL,
    source_ordinals INTEGER[] NOT NULL,
    PRIMARY KEY (tenant_id, device_asset_id, copy_id, revision),
    UNIQUE (tenant_id, message_id),
    FOREIGN KEY (tenant_id, device_asset_id, copy_id, revision)
        REFERENCES ingestion.tcp_decode_revisions (tenant_id, device_asset_id, copy_id, revision),
    FOREIGN KEY (tenant_id, message_id, protocol_package_id, protocol_package_version)
        REFERENCES ingestion.accepted_messages (tenant_id, message_id, protocol_package_id, protocol_package_version)
);
COMMENT ON TABLE ingestion.tcp_signal_projections IS 'Committed synthetic result per exact copy and decode revision. Empty ordinals mean terminal zero output.';
COMMENT ON COLUMN ingestion.tcp_signal_projections.source_ordinals IS 'Original zero-based CAN frame ordinal at each dense decoded output index plus one.';
CREATE TRIGGER tcp_projection_immutable BEFORE UPDATE OR DELETE ON ingestion.tcp_signal_projections
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
