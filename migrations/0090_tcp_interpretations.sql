-- Additive synthetic profile only. Brief FK locks, no backfill. Disable
-- selection before rollback and retain revisions and unpublished work.
CREATE TABLE ingestion.tcp_bench_assignments (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    channel_id TEXT NOT NULL,
    route_revision BIGINT NOT NULL,
    assignment BIGINT GENERATED ALWAYS AS IDENTITY,
    catalogue SMALLINT NOT NULL CHECK (catalogue IN (1, 2)),
    valid_from_ms BIGINT NOT NULL CHECK (valid_from_ms >= 0),
    valid_until_ms BIGINT NOT NULL CHECK (valid_until_ms > valid_from_ms),
    uncertainty_ms INTEGER NOT NULL CHECK (uncertainty_ms >= 0),
    PRIMARY KEY (tenant_id, device_asset_id, assignment),
    FOREIGN KEY (tenant_id, device_asset_id, channel_id, route_revision)
        REFERENCES ingestion.record_route_revisions (tenant_id, device_asset_id, channel_id, revision)
);
COMMENT ON TABLE ingestion.tcp_bench_assignments IS 'Each revision replaces the complete synthetic assignment. Outside its half-open UTC window the device is unbound.';
COMMENT ON COLUMN ingestion.tcp_bench_assignments.catalogue IS 'Immutable bench definitions. CAN0 slot 1 standard classical 301 hex, eight bytes, first unsigned big-endian word. Revision 1 identity, revision 2 half units.';

-- Assignment writers share the custody history lock. A writer racing the
-- final check cannot publish new history between that check and commit.
CREATE FUNCTION ingestion.lock_tcp_assignment() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_advisory_xact_lock(hashtext(NEW.tenant_id), hashtext(NEW.device_asset_id));
    RETURN NEW;
END;
$$;
CREATE TRIGGER tcp_assignment_lock BEFORE INSERT ON ingestion.tcp_bench_assignments
    FOR EACH ROW EXECUTE FUNCTION ingestion.lock_tcp_assignment();
CREATE TRIGGER tcp_assignment_immutable BEFORE UPDATE OR DELETE ON ingestion.tcp_bench_assignments
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();

CREATE TABLE ingestion.tcp_decode_revisions (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    copy_id BIGINT NOT NULL,
    revision INTEGER NOT NULL CHECK (revision > 0),
    generation BIGINT GENERATED ALWAYS AS IDENTITY,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    assignment BIGINT,
    samples JSONB NOT NULL CHECK (jsonb_typeof(samples) = 'array'),
    winner_ms BIGINT,
    alarm_active BOOLEAN,
    predecessor INTEGER GENERATED ALWAYS AS (nullif(revision - 1, 0)) STORED,
    publication INTEGER GENERATED ALWAYS AS (
        CASE WHEN revision > 1 OR alarm_active IS NOT NULL THEN revision END
    ) STORED,
    PRIMARY KEY (tenant_id, device_asset_id, copy_id, revision),
    FOREIGN KEY (tenant_id, device_asset_id, copy_id, predecessor)
        REFERENCES ingestion.tcp_decode_revisions (tenant_id, device_asset_id, copy_id, revision),
    UNIQUE (tenant_id, device_asset_id, generation),
    FOREIGN KEY (tenant_id, device_asset_id, copy_id)
        REFERENCES ingestion.tcp_pending_interpretations (tenant_id, device_asset_id, copy_id),
    FOREIGN KEY (tenant_id, device_asset_id, assignment)
        REFERENCES ingestion.tcp_bench_assignments (tenant_id, device_asset_id, assignment),
    CHECK ((winner_ms IS NULL) = (alarm_active IS NULL)),
    CHECK (alarm_active IS NULL OR assignment IS NOT NULL)
);
COMMENT ON COLUMN ingestion.tcp_decode_revisions.samples IS 'Wire ordinals and body-relative payload ranges, acquisition and interpretation evidence. Original body and reader pins remain authoritative.';
COMMENT ON COLUMN ingestion.tcp_decode_revisions.alarm_active IS 'Bench threshold at the latest decoded sample in this copy. NULL means no observation, never a clearance.';
CREATE TRIGGER tcp_decode_immutable BEFORE UPDATE OR DELETE ON ingestion.tcp_decode_revisions
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();

CREATE TABLE ingestion.tcp_decode_publications (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    copy_id BIGINT NOT NULL,
    revision INTEGER NOT NULL,
    PRIMARY KEY (tenant_id, device_asset_id, copy_id, revision),
    FOREIGN KEY (tenant_id, device_asset_id, copy_id, revision)
        REFERENCES ingestion.tcp_decode_revisions (tenant_id, device_asset_id, copy_id, revision)
);
COMMENT ON TABLE ingestion.tcp_decode_publications IS 'Idempotent pending interpretation publications. Revisions after one are historical corrections, never live alarm deliveries.';
CREATE TRIGGER tcp_publication_immutable BEFORE UPDATE OR DELETE ON ingestion.tcp_decode_publications
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();

ALTER TABLE ingestion.tcp_decode_revisions ADD CONSTRAINT fk_tcp_decode_publication
    FOREIGN KEY (tenant_id, device_asset_id, copy_id, publication)
    REFERENCES ingestion.tcp_decode_publications (tenant_id, device_asset_id, copy_id, revision)
    DEFERRABLE INITIALLY DEFERRED;

CREATE VIEW ingestion.tcp_latest_decode AS
SELECT DISTINCT ON (tenant_id, device_asset_id, copy_id)
    tenant_id, device_asset_id, copy_id, revision, generation, recorded_at, assignment, samples, winner_ms, alarm_active
FROM ingestion.tcp_decode_revisions
ORDER BY tenant_id, device_asset_id, copy_id, revision DESC;

-- Recompute the winning observation after a correction, including a retraction.
CREATE VIEW ingestion.tcp_bench_alarm AS
SELECT DISTINCT ON (tenant_id, device_asset_id)
    tenant_id, device_asset_id, copy_id, revision, winner_ms, alarm_active
FROM ingestion.tcp_latest_decode
WHERE winner_ms IS NOT NULL
ORDER BY tenant_id, device_asset_id, winner_ms DESC, copy_id DESC;
