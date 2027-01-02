-- Additive, empty tables. The registration FK takes a brief DDL lock.
-- No rewrite or backfill. Disable writers before rollback and retain both
-- tables through replay, including unresolved disputes and pending work.
CREATE TABLE ingestion.tcp_record_copies (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    copy_id BIGINT GENERATED ALWAYS AS IDENTITY,
    major SMALLINT NOT NULL CHECK (major = 2),
    packet_type SMALLINT NOT NULL,
    queue SMALLINT NOT NULL CHECK (queue IN (0, 1)),
    boot BIGINT NOT NULL CHECK (boot BETWEEN 1 AND 4294967295),
    sequence_number BIGINT NOT NULL CHECK (sequence_number BETWEEN 0 AND 4294967295),
    period_boot BIGINT NOT NULL CHECK (period_boot BETWEEN 0 AND boot),
    body BYTEA NOT NULL CHECK (octet_length(body) BETWEEN 12 AND 1024),
    receipt_digest BYTEA GENERATED ALWAYS AS (
        substring(sha256((CASE WHEN queue = 1 THEN decode('f10210', 'hex')
                               ELSE decode('f10211', 'hex') END) || body) FROM 1 FOR 16)
    ) STORED NOT NULL,
    outcome TEXT NOT NULL CHECK (outcome = 'accepted' AND octet_length(body) >= 24),
    PRIMARY KEY (tenant_id, device_asset_id, copy_id),
    FOREIGN KEY (tenant_id, device_asset_id)
        REFERENCES metadata.communication_devices (tenant_id, device_asset_id) ON DELETE RESTRICT,
    CHECK (packet_type = 17 - queue AND get_byte(body, 0) = queue),
    CHECK (substring(body FROM 5 FOR 4) = substring(int8send(boot) FROM 5 FOR 4)),
    CHECK (substring(body FROM 9 FOR 4) = substring(int8send(sequence_number) FROM 5 FOR 4)),
    UNIQUE (tenant_id, device_asset_id, major, packet_type, body)
);

-- A digest narrows a search. It is never a uniqueness or equality guarantee.
CREATE INDEX ix_tcp_record_digest ON ingestion.tcp_record_copies
    (tenant_id, device_asset_id, receipt_digest);
-- Rival copies cannot win even when their creating boots differ. A later
-- quarantine writer can preserve their evidence without another acceptance.
CREATE UNIQUE INDEX uq_tcp_record_position ON ingestion.tcp_record_copies
    (tenant_id, device_asset_id, queue, period_boot, sequence_number)
    WHERE outcome = 'accepted';
CREATE UNIQUE INDEX uq_tcp_record_identity ON ingestion.tcp_record_copies
    (tenant_id, device_asset_id, major, packet_type, boot, sequence_number)
    WHERE outcome = 'accepted';

COMMENT ON TABLE ingestion.tcp_record_copies IS 'Immutable major 2 original item bodies and terminal outcomes. No packet headers or session facts in the copy key.';
COMMENT ON COLUMN ingestion.tcp_record_copies.period_boot IS 'Confirmed queue reset boot, or zero for verified original continuity. Never infer zero from missing history.';
COMMENT ON COLUMN ingestion.tcp_record_copies.receipt_digest IS 'First 16 bytes of SHA-256 over marker, major, original type and complete item body.';

-- The immutable work reference is the scoped copy ID. Preserve the winning
-- arrival separately. Later processing progress belongs in separate rows.
CREATE TABLE ingestion.tcp_pending_interpretations (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    copy_id BIGINT NOT NULL,
    received_at_ms BIGINT NOT NULL,
    channel_id TEXT NOT NULL CHECK (channel_id ~ '^[A-Za-z0-9._-]{1,128}$'),
    route_revision BIGINT NOT NULL CHECK (route_revision BETWEEN 1 AND 4294967295),
    reader JSONB NOT NULL CHECK (
        jsonb_typeof(reader) = 'object'
        AND reader ?& ARRAY['package_id', 'package_version', 'digest', 'world', 'policy', 'execution']
        AND reader ->> 'world' = 'record-v1'
    ),
    PRIMARY KEY (tenant_id, device_asset_id, copy_id),
    FOREIGN KEY (tenant_id, device_asset_id, copy_id)
        REFERENCES ingestion.tcp_record_copies (tenant_id, device_asset_id, copy_id) ON DELETE RESTRICT
);
COMMENT ON TABLE ingestion.tcp_pending_interpretations IS 'One initial pending interpretation per accepted copy. Preserve the original route and execution pins through replay.';
COMMENT ON COLUMN ingestion.tcp_pending_interpretations.received_at_ms IS 'First successful arrival, Unix milliseconds. Never use as capture time.';

ALTER TABLE ingestion.tcp_record_copies ADD CONSTRAINT fk_tcp_record_required_work
    FOREIGN KEY (tenant_id, device_asset_id, copy_id)
    REFERENCES ingestion.tcp_pending_interpretations (tenant_id, device_asset_id, copy_id)
    ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED;

CREATE TRIGGER tcp_record_immutable BEFORE UPDATE OR DELETE ON ingestion.tcp_record_copies
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
CREATE TRIGGER tcp_pending_immutable BEFORE UPDATE OR DELETE ON ingestion.tcp_pending_interpretations
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
