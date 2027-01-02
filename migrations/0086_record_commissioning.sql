-- Empty record-v1 tables only. Foreign keys briefly lock registration,
-- actor and package tables. No rewrite, backfill or legacy enum changes.
-- Stop new selection before rollback. Retain all revisions for pending work.
CREATE TABLE ingestion.record_admissions (
    tenant_id TEXT NOT NULL,
    admission_id BIGINT GENERATED ALWAYS AS IDENTITY,
    protocol_package_id TEXT NOT NULL,
    protocol_package_version TEXT NOT NULL,
    artifact_sha256 BYTEA NOT NULL,
    wit_world TEXT NOT NULL CHECK (wit_world = 'record-v1'),
    policy_version INTEGER NOT NULL CHECK (policy_version = 1),
    execution BYTEA NOT NULL CHECK (octet_length(execution) = 32),
    actor_id TEXT NOT NULL REFERENCES identity.actors (actor_id),
    admitted_at_ms BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, admission_id),
    UNIQUE (tenant_id, protocol_package_id, protocol_package_version, wit_world, policy_version, execution),
    FOREIGN KEY (tenant_id, protocol_package_id, protocol_package_version, artifact_sha256)
        REFERENCES metadata.protocol_package_releases
            (tenant_id, protocol_package_id, protocol_package_version, artifact_sha256),
    FOREIGN KEY (tenant_id, artifact_sha256)
        REFERENCES ingestion.protocol_artifacts (tenant_id, artifact_sha256)
);
COMMENT ON TABLE ingestion.record_admissions IS 'First successful isolated record-v1 review for a release and execution fingerprint. No device authority.';

CREATE TABLE ingestion.record_route_revisions (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    channel_id TEXT NOT NULL CHECK (channel_id ~ '^[A-Za-z0-9._-]{1,128}$'),
    revision BIGINT NOT NULL CHECK (revision BETWEEN 1 AND 4294967295),
    admission_id BIGINT,
    actor_id TEXT NOT NULL REFERENCES identity.actors (actor_id),
    recorded_at_ms BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, device_asset_id, channel_id, revision),
    FOREIGN KEY (tenant_id, device_asset_id)
        REFERENCES metadata.communication_devices (tenant_id, device_asset_id),
    FOREIGN KEY (tenant_id, admission_id)
        REFERENCES ingestion.record_admissions (tenant_id, admission_id)
);
COMMENT ON TABLE ingestion.record_route_revisions IS 'Immutable device and listener selections. Null admission disables new sessions without erasing historical pins.';

CREATE TABLE ingestion.record_route_heads (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    channel_id TEXT NOT NULL,
    revision BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, device_asset_id, channel_id),
    FOREIGN KEY (tenant_id, device_asset_id, channel_id, revision)
        REFERENCES ingestion.record_route_revisions (tenant_id, device_asset_id, channel_id, revision)
        DEFERRABLE INITIALLY DEFERRED
);
COMMENT ON TABLE ingestion.record_route_heads IS 'Current selection revision advanced by compare-and-swap. Separate from legacy channel heads.';

CREATE TABLE ingestion.record_device_ids (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    device_id TEXT COLLATE "C" NOT NULL CHECK (device_id ~ '^[A-Z0-9][A-Z0-9-]{2,31}$'),
    PRIMARY KEY (tenant_id, device_asset_id, device_id),
    UNIQUE (device_id),
    FOREIGN KEY (tenant_id, device_asset_id)
        REFERENCES metadata.communication_devices (tenant_id, device_asset_id)
);
COMMENT ON TABLE ingestion.record_device_ids IS 'Installation-wide reservation of exact HELLO bytes to a canonical registration. No reuse after disablement.';

CREATE TABLE ingestion.record_device_grants (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    channel_id TEXT NOT NULL,
    revision BIGINT NOT NULL,
    device_id TEXT COLLATE "C" NOT NULL,
    actor_id TEXT NOT NULL REFERENCES identity.actors (actor_id),
    granted_at_ms BIGINT NOT NULL,
    PRIMARY KEY (tenant_id, device_asset_id, channel_id, revision),
    FOREIGN KEY (tenant_id, device_asset_id, channel_id, revision)
        REFERENCES ingestion.record_route_revisions (tenant_id, device_asset_id, channel_id, revision),
    FOREIGN KEY (tenant_id, device_asset_id, device_id)
        REFERENCES ingestion.record_device_ids (tenant_id, device_asset_id, device_id)
);
COMMENT ON TABLE ingestion.record_device_grants IS 'Explicit manager approval of a device ID for one route revision. Replacing the head invalidates this grant.';

CREATE TRIGGER record_admission_immutable BEFORE UPDATE OR DELETE ON ingestion.record_admissions
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
CREATE TRIGGER record_revision_immutable BEFORE UPDATE OR DELETE ON ingestion.record_route_revisions
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
CREATE TRIGGER record_id_immutable BEFORE UPDATE OR DELETE ON ingestion.record_device_ids
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
CREATE TRIGGER record_grant_immutable BEFORE UPDATE OR DELETE ON ingestion.record_device_grants
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();

CREATE TRIGGER record_head_sequence BEFORE INSERT OR UPDATE ON ingestion.record_route_heads
    FOR EACH ROW EXECUTE FUNCTION ingestion.enforce_protocol_route_head();
CREATE TRIGGER record_head_permanent BEFORE DELETE ON ingestion.record_route_heads
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();

CREATE FUNCTION ingestion.enforce_record_route_append() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.revision IS DISTINCT FROM (
        SELECT revision FROM ingestion.record_route_heads
        WHERE tenant_id = NEW.tenant_id AND device_asset_id = NEW.device_asset_id
            AND channel_id = NEW.channel_id
    ) THEN
        RAISE EXCEPTION 'record revision must match current head' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER record_revision_sequence BEFORE INSERT ON ingestion.record_route_revisions
    FOR EACH ROW EXECUTE FUNCTION ingestion.enforce_record_route_append();
