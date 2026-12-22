-- Preserve one immutable MQTT v1 origin per device event and replay input.
-- No backfill or rewrite. Drain writers for the brief DDL locks. Existing
-- transports keep their original facts and do not require origin rows.
-- Virtual columns allow scoped row locks without granting configuration edits.
ALTER TABLE ingestion.protocol_route_heads
    ADD COLUMN runtime_lock_guard boolean GENERATED ALWAYS AS (true) VIRTUAL;
ALTER TABLE metadata.asset_external_identifiers
    ADD COLUMN runtime_lock_guard boolean GENERATED ALWAYS AS (true) VIRTUAL;
COMMENT ON COLUMN ingestion.protocol_route_heads.runtime_lock_guard IS
    'Column-level UPDATE target for route locks during durable acceptance.';
COMMENT ON COLUMN metadata.asset_external_identifiers.runtime_lock_guard IS
    'Column-level UPDATE target for identifier locks during durable acceptance.';

-- The issuer, gateway claim and deployment labels are historical evidence.
-- Keep no secrets, packet handles or live delivery rights. The exact uplink
-- includes the generation and fixes the sole corresponding receipt topic.
CREATE TABLE ingestion.mqtt_origins (
    tenant_id text NOT NULL,
    message_id text NOT NULL,
    device_asset_id text NOT NULL,
    event_key bytea NOT NULL,
    channel_id text NOT NULL,
    route_revision bigint NOT NULL,
    broker text NOT NULL,
    principal text NOT NULL,
    client_id text NOT NULL,
    uplink text NOT NULL,
    authority text NOT NULL,
    identifier text NOT NULL,
    CONSTRAINT pk_mqtt_origins PRIMARY KEY (tenant_id, device_asset_id, event_key),
    CONSTRAINT uq_mqtt_origins_message UNIQUE (tenant_id, message_id),
    CONSTRAINT fk_mqtt_origins_work FOREIGN KEY (tenant_id, message_id)
        REFERENCES ingestion.replay_work (tenant_id, message_id) ON DELETE RESTRICT,
    CONSTRAINT fk_mqtt_origins_route FOREIGN KEY (tenant_id, device_asset_id, channel_id, route_revision)
        REFERENCES ingestion.protocol_route_revisions (tenant_id, device_asset_id, channel_id, revision) ON DELETE RESTRICT,
    CONSTRAINT ck_mqtt_origins_binding CHECK (
        btrim(broker) <> '' AND btrim(principal) <> '' AND btrim(client_id) <> ''
        AND metadata.is_valid_identifier(authority)
        AND identifier COLLATE "C" ~ '^[a-z0-9]{1,32}$'
        AND uplink COLLATE "C" ~ '^fiq/v1/t/[a-z0-9]{1,16}/c/[a-z0-9]{1,16}/d/[a-z0-9]{1,16}/g/[a-z0-9]{1,16}/up$'),
    -- Network-order lengths are byte counts. The zero byte separates the
    -- fixed profile tag from the two length-prefixed UTF-8 fields.
    CONSTRAINT ck_mqtt_origins_identity CHECK (
        octet_length(event_key) = 16 AND message_id = 'mqtt.v1.' || encode(sha256(
            convert_to('fleetiq/mqtt/event/v1', 'UTF8') || decode('00', 'hex')
            || int4send(octet_length(convert_to(tenant_id, 'UTF8'))) || convert_to(tenant_id, 'UTF8')
            || int4send(octet_length(convert_to(device_asset_id, 'UTF8'))) || convert_to(device_asset_id, 'UTF8')
            || event_key), 'hex'))
);
COMMENT ON TABLE ingestion.mqtt_origins IS 'Immutable MQTT v1 first receipt. Replay work retains the exact frame, first clock and execution context.';
COMMENT ON COLUMN ingestion.mqtt_origins.event_key IS 'Opaque 16-byte producer key scoped to tenant and communication asset across all MQTT channels.';
COMMENT ON COLUMN ingestion.mqtt_origins.uplink IS 'Exact generation-qualified uplink. The v1 receipt path replaces the final up segment with receipt.';

-- Existing replay guards pin message device/package to session and enforce
-- empty initial state. Bind that immutable work to the selected route and
-- gateway envelope as well, even for direct SQL inserts.
CREATE FUNCTION ingestion.guard_mqtt_origin() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM ingestion.replay_work w
        JOIN ingestion.accepted_messages m USING (tenant_id, message_id)
        JOIN ingestion.replay_sessions s ON s.tenant_id = w.tenant_id AND s.session_id = w.session_id
        JOIN ingestion.protocol_route_revisions r ON r.tenant_id = s.tenant_id
            AND r.device_asset_id = s.device_asset_id AND r.channel_id = NEW.channel_id
            AND r.revision = NEW.route_revision AND r.protocol_package_id = s.protocol_package_id
            AND r.protocol_package_version = s.protocol_package_version
            AND r.wit_world = s.wit_world AND r.policy_version = s.admission_policy
        WHERE w.tenant_id = NEW.tenant_id AND w.message_id = NEW.message_id
            AND w.session_id = NEW.message_id AND w.sequence = 1 AND octet_length(w.pre_state) = 0
            AND s.current_sequence = 0
            AND s.device_asset_id = NEW.device_asset_id AND s.wit_world = 'identity-v1'
            AND s.admission_policy = 1 AND s.execution_policy = 1
            AND octet_length(m.payload) = 22 + octet_length(NEW.identifier)
            AND substring(m.payload FROM 1 FOR 17) = decode('01', 'hex') || NEW.event_key
            AND get_byte(m.payload, 17) = octet_length(NEW.identifier)
            AND substring(m.payload FROM 19 FOR octet_length(NEW.identifier)) = convert_to(NEW.identifier, 'UTF8')
        FOR SHARE OF s
    ) THEN
        RAISE EXCEPTION 'Invalid MQTT origin evidence' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
COMMENT ON FUNCTION ingestion.guard_mqtt_origin() IS 'Require a compatible immutable gateway frame, replay input and route revision.';
-- Check provenance once and retain the origin for the lifetime of the fact.
CREATE TRIGGER mqtt_origin_guard BEFORE INSERT ON ingestion.mqtt_origins
    FOR EACH ROW EXECUTE FUNCTION ingestion.guard_mqtt_origin();
CREATE TRIGGER mqtt_origin_immutable BEFORE UPDATE OR DELETE ON ingestion.mqtt_origins
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();

-- An origin can only attach before turn one completes. Its shared lock on
-- the checkpoint excludes advancement until that origin commits. Any valid
-- successor must see the advanced checkpoint and therefore the origin too.
CREATE FUNCTION ingestion.guard_mqtt_successor() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM ingestion.mqtt_origins
        WHERE tenant_id = NEW.tenant_id AND message_id = NEW.session_id
    ) THEN
        RAISE EXCEPTION 'MQTT events have a single replay turn'
            USING ERRCODE = '23514', CONSTRAINT = 'ck_mqtt_single_turn';
    END IF;
    RETURN NEW;
END;
$$;
COMMENT ON FUNCTION ingestion.guard_mqtt_successor() IS 'Prevent generic replay from extending a completed MQTT event.';
-- TCP session nonces never have this prefix. Its role needs no MQTT reads.
CREATE TRIGGER replay_work_mqtt_successor BEFORE INSERT ON ingestion.replay_work
    FOR EACH ROW WHEN (NEW.sequence > 1 AND NEW.session_id LIKE 'mqtt.v1.%')
    EXECUTE FUNCTION ingestion.guard_mqtt_successor();
