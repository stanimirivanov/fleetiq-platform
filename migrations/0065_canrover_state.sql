-- Retained FMS metadata and status have no queued record identity. Append
-- only applicable, authorized revisions and select one head per exact topic.
-- Drain writers for the route FK and exclusive quarantine constraint scan.
-- No rewrite or backfill. Retain all evidence on rollback.

-- State damage is broker-only, with neither a ring nor a terminal outcome.
ALTER TABLE ingestion.canrover_quarantine
    DROP CONSTRAINT ck_canrover_quarantine_scope,
    ADD CONSTRAINT ck_canrover_quarantine_scope CHECK (
        metadata.is_valid_identifier(authority)
        AND org COLLATE "C" ~ '^[a-z0-9-]{2,16}$'
        AND did COLLATE "C" ~ '^[A-Z0-9][A-Z0-9-]{2,31}$'
        AND (ring IS NULL OR ring IN ('e', 't'))
        AND ((topic = 'fms/v1/' || org || '/dev/' || did || '/evt'
                AND ring IS NOT DISTINCT FROM 'e' AND reason NOT IN ('stored', 'unreadable'))
            OR topic = 'fms/v1/' || org || '/dev/' || did || '/recover'
            OR (topic IN ('fms/v1/' || org || '/dev/' || did || '/meta',
                    'fms/v1/' || org || '/dev/' || did || '/status')
                AND ring IS NULL AND boot IS NULL AND ring_sequence IS NULL
                AND stable_bytes IS NULL AND message_id IS NULL))
        AND received_at_ms >= 0 AND octet_length(payload) <= 16384
        AND (stable_bytes IS NULL OR octet_length(stable_bytes) BETWEEN 1 AND octet_length(payload))
        AND (boot IS NULL OR boot BETWEEN 1 AND 4294967295)
        AND (ring_sequence IS NULL OR ring_sequence BETWEEN 0 AND 4294967295));
COMMENT ON TABLE ingestion.canrover_quarantine IS 'Exact admitted damage and immutable alert handoffs. State damage has no queue identity.';
COMMENT ON COLUMN ingestion.canrover_quarantine.ring IS 'Original queue, absent for unverifiable recovery or retained state.';

-- Host receipt and alert times are nonnegative Unix milliseconds. The
-- independent device counters in the original CBOR determine applicability.
CREATE TABLE ingestion.canrover_snapshots (
    tenant_id text NOT NULL,
    evidence_id bigint GENERATED ALWAYS AS IDENTITY,
    device_asset_id text NOT NULL,
    channel_id text NOT NULL,
    route_revision bigint NOT NULL,
    authority text NOT NULL,
    org text NOT NULL,
    did text NOT NULL,
    topic text NOT NULL,
    received_at_ms bigint NOT NULL,
    payload bytea NOT NULL,
    execution_sha256 bytea NOT NULL,
    advanced boolean NOT NULL,
    heartbeat_seconds integer,
    stuck_since_ms bigint,
    queue_alert text,
    CONSTRAINT pk_canrover_snapshots PRIMARY KEY (tenant_id, evidence_id),
    CONSTRAINT fk_canrover_snapshots_route FOREIGN KEY (tenant_id, device_asset_id, channel_id, route_revision)
        REFERENCES ingestion.protocol_route_revisions (tenant_id, device_asset_id, channel_id, revision)
        ON DELETE RESTRICT,
    CONSTRAINT ck_canrover_snapshots_scope CHECK (
        metadata.is_valid_identifier(authority)
        AND org COLLATE "C" ~ '^[a-z0-9-]{2,16}$'
        AND did COLLATE "C" ~ '^[A-Z0-9][A-Z0-9-]{2,31}$'
        AND received_at_ms >= 0 AND octet_length(payload) BETWEEN 1 AND 16384
        AND octet_length(execution_sha256) = 32),
    CONSTRAINT ck_canrover_snapshots_kind CHECK (
        (topic = 'fms/v1/' || org || '/dev/' || did || '/meta'
            AND heartbeat_seconds IS NULL AND stuck_since_ms IS NULL AND queue_alert IS NULL)
        OR (topic = 'fms/v1/' || org || '/dev/' || did || '/status'
            AND heartbeat_seconds IS NOT NULL AND heartbeat_seconds BETWEEN 60 AND 3600)),
    CONSTRAINT ck_canrover_snapshots_alert CHECK (
        (stuck_since_ms IS NULL OR stuck_since_ms >= 0)
        AND (queue_alert IS NULL
            OR (queue_alert = 'raised' AND stuck_since_ms IS NOT DISTINCT FROM received_at_ms)
            OR (queue_alert = 'cleared' AND stuck_since_ms IS NULL)))
);
COMMENT ON TABLE ingestion.canrover_snapshots IS 'Applied retained QoS 1 reports. Metadata includes private device fields and exact slot lists. No receipt rights.';
COMMENT ON COLUMN ingestion.canrover_snapshots.advanced IS 'Report advanced within this subscriber connection. Never evidence of socket or device health.';
COMMENT ON COLUMN ingestion.canrover_snapshots.queue_alert IS 'Durable queue.stuck operator transition with the exact report that raised or cleared it.';
COMMENT ON COLUMN ingestion.canrover_snapshots.stuck_since_ms IS 'Outstanding queue.stuck alert since host receipt, carried through Wills. NULL means none observed.';

-- Read one row for each of the two commissioned topics, independent of history.
CREATE INDEX ix_canrover_snapshots_latest ON ingestion.canrover_snapshots
    (tenant_id, device_asset_id, channel_id, authority, topic, evidence_id DESC);
-- The same immutable identity-v1 admission is mandatory for damage and state.
COMMENT ON FUNCTION ingestion.guard_canrover_quarantine() IS 'Require the selected CANRover identity-v1 release for quarantine and retained snapshot evidence.';
CREATE TRIGGER canrover_snapshot_guard BEFORE INSERT ON ingestion.canrover_snapshots
    FOR EACH ROW EXECUTE FUNCTION ingestion.guard_canrover_quarantine();
-- Queue transitions and metadata changes remain available for reconciliation.
CREATE TRIGGER canrover_snapshots_immutable BEFORE UPDATE OR DELETE ON ingestion.canrover_snapshots
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
