-- Additive bench-only evidence. Brief FK lock, no backfill or rewrite.
-- Disable the catalogue listener before rollback. Retain the original events.
CREATE TABLE ingestion.tcp_bench_anchors (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    copy_id BIGINT NOT NULL,
    utc_ms NUMERIC(20, 0) NOT NULL CHECK (utc_ms BETWEEN 0 AND 18446744073709551615),
    uptime_ms NUMERIC(20, 0) NOT NULL CHECK (uptime_ms BETWEEN 0 AND 18446744073709551615),
    PRIMARY KEY (tenant_id, device_asset_id, copy_id),
    FOREIGN KEY (tenant_id, device_asset_id, copy_id)
        REFERENCES ingestion.tcp_pending_interpretations (tenant_id, device_asset_id, copy_id)
);
COMMENT ON TABLE ingestion.tcp_bench_anchors IS 'Verified UTC and uptime pair from an accepted bench CLOCK_ANCHOR event.';
CREATE TRIGGER tcp_anchor_immutable BEFORE UPDATE OR DELETE ON ingestion.tcp_bench_anchors
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();

-- Multiple anchors remain distinct evidence. Never silently pick a new
-- time basis for a published signal or treat uptime as receipt time.
CREATE VIEW ingestion.tcp_bench_anchored_samples AS
SELECT r.tenant_id, r.device_asset_id, r.copy_id, r.revision, s.ordinal, s.fd,
    a.copy_id AS anchor_copy_id, a.utc_ms + s.capture_ms - a.uptime_ms AS derived_ms
FROM ingestion.tcp_decode_revisions AS r
JOIN ingestion.tcp_record_copies AS c USING (tenant_id, device_asset_id, copy_id)
JOIN ingestion.tcp_record_copies AS e
    ON e.tenant_id = c.tenant_id AND e.device_asset_id = c.device_asset_id AND e.boot = c.boot
JOIN ingestion.tcp_bench_anchors AS a
    ON a.tenant_id = e.tenant_id AND a.device_asset_id = e.device_asset_id AND a.copy_id = e.copy_id
CROSS JOIN LATERAL jsonb_to_recordset(r.samples) AS s (
    ordinal INTEGER, fd BOOLEAN, clock INTEGER, capture_ms NUMERIC
)
WHERE c.queue = 1 AND e.queue = 0 AND s.clock = 0 AND a.utc_ms + s.capture_ms >= a.uptime_ms;
