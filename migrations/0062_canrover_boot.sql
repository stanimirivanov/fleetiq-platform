-- FMS v1 boot acceptance extends the immutable raw log with tenant-owned
-- evidence and one pending application delivery. No replay session is created.
-- Drain writers for the brief FK locks. No backfill or table rewrite. Fence
-- this opt-in route and retain both tables for recovery on rollback.

-- The revision pins the admitted release, artifact and identity world. Keep
-- the live execution fingerprint independently of future worker upgrades.
CREATE TABLE ingestion.canrover_events (
    tenant_id text NOT NULL,
    message_id text NOT NULL,
    device_asset_id text NOT NULL,
    channel_id text NOT NULL,
    route_revision bigint NOT NULL,
    authority text NOT NULL,
    org text NOT NULL,
    did text NOT NULL,
    ring text NOT NULL,
    boot bigint NOT NULL,
    ring_sequence bigint NOT NULL,
    topic text NOT NULL,
    qos smallint NOT NULL,
    history boolean NOT NULL,
    stable_bytes bytea NOT NULL,
    execution_policy integer NOT NULL,
    execution_sha256 bytea NOT NULL,
    outcome text NOT NULL,
    CONSTRAINT pk_canrover_events PRIMARY KEY (tenant_id, message_id),
    CONSTRAINT uq_canrover_events_original UNIQUE
        (tenant_id, device_asset_id, org, did, ring, boot, ring_sequence),
    CONSTRAINT fk_canrover_events_message FOREIGN KEY (tenant_id, message_id)
        REFERENCES ingestion.accepted_messages (tenant_id, message_id) ON DELETE RESTRICT,
    CONSTRAINT fk_canrover_events_route FOREIGN KEY (tenant_id, device_asset_id, channel_id, route_revision)
        REFERENCES ingestion.protocol_route_revisions (tenant_id, device_asset_id, channel_id, revision)
        ON DELETE RESTRICT,
    CONSTRAINT ck_canrover_events_boot CHECK (
        metadata.is_valid_identifier(authority)
        AND org COLLATE "C" ~ '^[a-z0-9-]{2,16}$'
        AND did COLLATE "C" ~ '^[A-Z0-9][A-Z0-9-]{2,31}$'
        AND ring = 'e' AND boot BETWEEN 1 AND 4294967295 AND ring_sequence BETWEEN 0 AND 4294967295
        AND topic = 'fms/v1/' || org || '/dev/' || did || '/evt' AND qos = 1
        AND octet_length(stable_bytes) BETWEEN 1 AND 16384
        AND execution_policy = 1 AND octet_length(execution_sha256) = 32 AND outcome = 'accepted'),
    -- Match the caller's v1 key. Length prefixes count UTF-8 bytes. The last
    -- four network-order bytes of each bounded bigint encode the full u32.
    CONSTRAINT ck_canrover_events_id CHECK (
        message_id = 'canrover.v1.' || encode(sha256(
            convert_to('fleetiq/canrover/record/v1', 'UTF8') || decode('00', 'hex')
            || int4send(octet_length(convert_to(tenant_id, 'UTF8'))) || convert_to(tenant_id, 'UTF8')
            || int4send(octet_length(convert_to(device_asset_id, 'UTF8'))) || convert_to(device_asset_id, 'UTF8')
            || int4send(octet_length(org)) || convert_to(org, 'UTF8')
            || int4send(octet_length(did)) || convert_to(did, 'UTF8')
            || convert_to(ring, 'UTF8') || substring(int8send(boot) FROM 5)
            || substring(int8send(ring_sequence) FROM 5)), 'hex'))
);
COMMENT ON TABLE ingestion.canrover_events IS 'Immutable CANRover boot disposition. The raw log holds the first Unix millisecond arrival and exact publication.';
COMMENT ON COLUMN ingestion.canrover_events.stable_bytes IS 'Complete deterministic CBOR after removing only top-level tp and h. Never compare just a digest.';
COMMENT ON COLUMN ingestion.canrover_events.execution_sha256 IS 'First isolated worker fingerprint. Historical execution requires a matching worker.';
COMMENT ON COLUMN ingestion.canrover_events.history IS 'Backlog flag of the first publication, independent of later journal retries.';

-- Enforce the cross-table binding even for direct SQL. All joined facts are
-- immutable. The trusted host checks CBOR and current authority separately.
CREATE FUNCTION ingestion.guard_canrover_event() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM ingestion.accepted_messages m
        JOIN ingestion.protocol_route_revisions r ON r.tenant_id = m.tenant_id
            AND r.device_asset_id = m.device_asset_id AND r.channel_id = NEW.channel_id
            AND r.revision = NEW.route_revision AND r.protocol_package_id = m.protocol_package_id
            AND r.protocol_package_version = m.protocol_package_version
        WHERE m.tenant_id = NEW.tenant_id AND m.message_id = NEW.message_id
            AND m.device_asset_id = NEW.device_asset_id AND m.received_at_ms >= 0
            AND octet_length(m.payload) BETWEEN octet_length(NEW.stable_bytes) AND 16384
            AND m.protocol_package_id = 'canrover.fms' AND m.protocol_package_version = '1'
            AND r.wit_world = 'identity-v1' AND r.policy_version = 1
    ) THEN
        RAISE EXCEPTION 'Invalid CANRover event evidence' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
COMMENT ON FUNCTION ingestion.guard_canrover_event() IS 'Require the selected identity-v1 boot release and exact device on the immutable raw message.';
-- Validate once, then forbid rewriting or removing the winning evidence.
CREATE TRIGGER canrover_event_guard BEFORE INSERT ON ingestion.canrover_events
    FOR EACH ROW EXECUTE FUNCTION ingestion.guard_canrover_event();
CREATE TRIGGER canrover_events_immutable BEFORE UPDATE OR DELETE ON ingestion.canrover_events
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();

-- A future consumer owns progress separately. Neither a consumer outage nor
-- a lost receipt can create a second work item or remove this one.
CREATE TABLE ingestion.canrover_application_work (
    tenant_id text NOT NULL,
    message_id text NOT NULL,
    status text NOT NULL,
    CONSTRAINT pk_canrover_application_work PRIMARY KEY (tenant_id, message_id),
    CONSTRAINT fk_canrover_application_work_event FOREIGN KEY (tenant_id, message_id)
        REFERENCES ingestion.canrover_events (tenant_id, message_id) ON DELETE RESTRICT,
    CONSTRAINT ck_canrover_application_work_pending CHECK (status = 'pending')
);
COMMENT ON TABLE ingestion.canrover_application_work IS 'One pending application handoff per accepted event, independent of protocol replay and live transport.';
-- The deferred reverse reference closes the pair at outer commit.
ALTER TABLE ingestion.canrover_events ADD CONSTRAINT fk_canrover_events_work
    FOREIGN KEY (tenant_id, message_id)
    REFERENCES ingestion.canrover_application_work (tenant_id, message_id)
    ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED;
-- Keep this handoff append-only until a consumer progress contract exists.
CREATE TRIGGER canrover_application_work_immutable BEFORE UPDATE OR DELETE ON ingestion.canrover_application_work
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
