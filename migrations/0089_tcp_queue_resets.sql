-- Additive, empty ledger. Brief registration FK and view dependency locks.
-- No rewrite or backfill. Disable selection before rollback and retain
-- every decision for delayed requests and historical position lookups.
CREATE TABLE ingestion.tcp_queue_resets (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    queue SMALLINT NOT NULL CHECK (queue IN (0, 1)),
    boot BIGINT NOT NULL CHECK (boot BETWEEN 1 AND 4294967295),
    reason SMALLINT NOT NULL CHECK (reason BETWEEN 0 AND 5),
    status SMALLINT NOT NULL CHECK (status BETWEEN 0 AND 2),
    PRIMARY KEY (tenant_id, device_asset_id, queue, boot, reason, status),
    FOREIGN KEY (tenant_id, device_asset_id)
        REFERENCES metadata.communication_devices (tenant_id, device_asset_id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX uq_tcp_queue_boundary ON ingestion.tcp_queue_resets
    (tenant_id, device_asset_id, queue, boot) WHERE status = 0;
CREATE TRIGGER tcp_reset_immutable BEFORE UPDATE OR DELETE ON ingestion.tcp_queue_resets
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
COMMENT ON TABLE ingestion.tcp_queue_resets IS 'Distinct durable major 2 decisions. Queue, reason and boot reconstruct the exact declaration with its required zero first sequence.';
COMMENT ON COLUMN ingestion.tcp_queue_resets.status IS 'Only confirmed (0) creates a numbering period. Superseded (1) and conflict (2) retain refusal evidence without moving the boundary.';

CREATE VIEW ingestion.queue_boundaries AS
SELECT tenant_id, device_asset_id, queue, boot
FROM ingestion.tcp_queue_resets WHERE status = 0
UNION ALL
SELECT tenant_id, device_asset_id, (CASE ring WHEN 'e' THEN 0 ELSE 1 END)::smallint, boot
FROM ingestion.canrover_ring_resets;
COMMENT ON VIEW ingestion.queue_boundaries IS 'Confirmed boundaries across transports. Use the greatest boot at or before creation, including when both transports witnessed the same reset.';
