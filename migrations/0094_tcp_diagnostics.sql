-- Additive bench evidence, brief FK lock. No historical reinterpretation.
-- Disable the catalogue listener before rollback and retain raw custody.
CREATE TABLE ingestion.tcp_diagnostics (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    copy_id BIGINT NOT NULL,
    entries JSONB NOT NULL CHECK (jsonb_typeof(entries) = 'array' AND jsonb_array_length(entries) > 0),
    PRIMARY KEY (tenant_id, device_asset_id, copy_id),
    FOREIGN KEY (tenant_id, device_asset_id, copy_id)
        REFERENCES ingestion.tcp_pending_interpretations (tenant_id, device_asset_id, copy_id)
);
COMMENT ON TABLE ingestion.tcp_diagnostics IS 'Original I/O order and bytes. Only valid assigned entries have a pre-scale integer string. Never session status or proof of reachability.';
CREATE TRIGGER tcp_diagnostics_immutable BEFORE UPDATE OR DELETE ON ingestion.tcp_diagnostics
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
