-- CANRover v1 telemetry custody. Preserve tenant-owned raw messages and the
-- shared T arbiter. A batch requires a complete first revision, equipment
-- state and ordered outbox instead of application work. Drain pilot writers
-- for exclusive validation scans, index builds (no rewrite).
-- Older assignments retain application work. No decoding backfill. Fence
-- writers and keep all evidence and pending messages on rollback.

-- Keep sequence reconciliation and acquisition evidence on one ledger.
-- A verified diagnostic may also close an equipment timeline gap.
ALTER TABLE ingestion.canrover_events
    ADD COLUMN requires_work boolean DEFAULT TRUE,
    ADD COLUMN normalisation_id text,
    ADD CONSTRAINT uq_canrover_normalisation_id UNIQUE (tenant_id, normalisation_id),
    ADD CONSTRAINT ck_canrover_normalisation_id CHECK (
        (normalisation_id IS NULL AND requires_work IS TRUE)
        OR (normalisation_id IS NOT NULL AND normalisation_id = message_id AND ring = 't' AND requires_work IS NOT FALSE)),
    DROP CONSTRAINT ck_canrover_events_boot,
    ADD CONSTRAINT ck_canrover_events_boot CHECK (
        metadata.is_valid_identifier(authority)
        AND org COLLATE "C" ~ '^[a-z0-9-]{2,16}$'
        AND did COLLATE "C" ~ '^[A-Z0-9][A-Z0-9-]{2,31}$'
        AND ring IN ('e', 't') AND boot BETWEEN 1 AND 4294967295 AND ring_sequence BETWEEN 0 AND 4294967295
        AND ((requires_work IS TRUE AND qos = 1 AND (
                (ring = 'e' AND topic IN ('fms/v1/' || org || '/dev/' || did || '/evt',
                    'fms/v1/' || org || '/dev/' || did || '/alm'))
                OR (ring = 't' AND topic = 'fms/v1/' || org || '/dev/' || did || '/diag')
                OR (topic = 'fms/v1/' || org || '/dev/' || did || '/recover' AND NOT history)))
            OR (requires_work IS NULL AND ring = 't' AND (
                (topic = 'fms/v1/' || org || '/dev/' || did || '/tlm/live' AND NOT history AND qos IN (0, 1))
                OR (topic = 'fms/v1/' || org || '/dev/' || did || '/tlm/hist' AND history AND qos = 1)
                OR (topic = 'fms/v1/' || org || '/dev/' || did || '/recover' AND NOT history AND qos = 1))))
        AND octet_length(stable_bytes) BETWEEN 1 AND 16384
        AND execution_policy = 1 AND octet_length(execution_sha256) = 32 AND outcome = 'accepted');

-- Reciprocal application references still require exactly one work item
-- for every non-batch. No batch can enter the restricted application view.
-- Only a batch has NULL requires_work, exempting it from the reverse
-- reference. A work item must always reference a TRUE event.
ALTER TABLE ingestion.canrover_application_work
    ADD COLUMN requires_work boolean NOT NULL DEFAULT TRUE,
    ADD CONSTRAINT ck_canrover_work_required CHECK (requires_work),
    ADD CONSTRAINT uq_canrover_work_required UNIQUE (tenant_id, message_id, requires_work);
ALTER TABLE ingestion.canrover_events
    ADD CONSTRAINT uq_canrover_event_required UNIQUE (tenant_id, message_id, requires_work),
    DROP CONSTRAINT fk_canrover_events_work,
    ADD CONSTRAINT fk_canrover_events_work FOREIGN KEY (tenant_id, message_id, requires_work)
        REFERENCES ingestion.canrover_application_work (tenant_id, message_id, requires_work)
        ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED;
-- Reinstall the unchanged outcome reference after the work reference.
-- A malformed orphan must still report the missing handoff first.
ALTER TABLE ingestion.canrover_events
    DROP CONSTRAINT fk_canrover_events_accepted,
    ADD CONSTRAINT fk_canrover_events_accepted FOREIGN KEY (tenant_id, message_id)
        REFERENCES ingestion.canrover_outcomes (tenant_id, accepted_id)
        ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED;
ALTER TABLE ingestion.canrover_application_work
    DROP CONSTRAINT fk_canrover_application_work_event,
    ADD CONSTRAINT fk_canrover_application_work_event FOREIGN KEY (tenant_id, message_id, requires_work)
        REFERENCES ingestion.canrover_events (tenant_id, message_id, requires_work) ON DELETE RESTRICT;
COMMENT ON COLUMN ingestion.canrover_events.requires_work IS 'TRUE for events, alarms and diagnostics. NULL only for a complete telemetry batch.';
COMMENT ON TABLE ingestion.canrover_events IS 'Immutable first acceptance across both rings. Telemetry and diagnostics share the T sequence and original record arbitration.';
COMMENT ON COLUMN ingestion.canrover_events.normalisation_id IS 'Same message ID for battery batches and diagnostics evaluated with the equipment timeline. NULL on earlier assignments and E.';

-- Keep first-copy QoS even for damaged or divergent live copies.
ALTER TABLE ingestion.canrover_quarantine
    ADD COLUMN qos smallint NOT NULL DEFAULT 1,
    ADD CONSTRAINT ck_canrover_quarantine_qos CHECK (qos = 1 OR (qos = 0 AND topic LIKE '%/tlm/live')),
    DROP CONSTRAINT ck_canrover_quarantine_scope,
    ADD CONSTRAINT ck_canrover_quarantine_scope CHECK (
        metadata.is_valid_identifier(authority)
        AND org COLLATE "C" ~ '^[a-z0-9-]{2,16}$'
        AND did COLLATE "C" ~ '^[A-Z0-9][A-Z0-9-]{2,31}$'
        AND (ring IS NULL OR ring IN ('e', 't'))
        AND ((topic = 'fms/v1/' || org || '/dev/' || did || '/evt'
                AND ring IS NOT DISTINCT FROM 'e' AND reason NOT IN ('stored', 'unreadable'))
            OR (topic = 'fms/v1/' || org || '/dev/' || did || '/alm'
                AND ring IS NOT DISTINCT FROM 'e' AND reason NOT IN ('invalid_boot', 'stored', 'unreadable'))
            OR (topic IN ('fms/v1/' || org || '/dev/' || did || '/diag',
                    'fms/v1/' || org || '/dev/' || did || '/tlm/live',
                    'fms/v1/' || org || '/dev/' || did || '/tlm/hist')
                AND ring IS NOT DISTINCT FROM 't' AND reason NOT IN ('invalid_boot', 'stored', 'unreadable'))
            OR topic = 'fms/v1/' || org || '/dev/' || did || '/recover'
            OR (topic IN ('fms/v1/' || org || '/dev/' || did || '/meta',
                    'fms/v1/' || org || '/dev/' || did || '/status')
                AND ring IS NULL AND boot IS NULL AND ring_sequence IS NULL
                AND stable_bytes IS NULL AND message_id IS NULL))
        AND received_at_ms >= 0 AND octet_length(payload) <= 16384
        AND (stable_bytes IS NULL OR octet_length(stable_bytes) BETWEEN 1 AND octet_length(payload))
        AND (boot IS NULL OR boot BETWEEN 1 AND 4294967295)
        AND (ring_sequence IS NULL OR ring_sequence BETWEEN 0 AND 4294967295));
COMMENT ON TABLE ingestion.canrover_quarantine IS 'Each authorized damaged or divergent copy with its own immutable alert. No QoS 0 receipt.';

-- Append the equipment state and its replay inputs in device lock order.
-- Gaps in the global identity after rollback have no protocol meaning.
-- Only a batch carries a revision. The worker evidence and the exact clock
-- and schedule are independent of later corrections and current metadata.
CREATE TABLE ingestion.canrover_normalisations (
    tenant_id text NOT NULL,
    message_id text NOT NULL,
    turn_id bigint GENERATED ALWAYS AS IDENTITY,
    catalogue text NOT NULL,
    context jsonb NOT NULL,
    equipment jsonb NOT NULL,
    revision jsonb,
    message_count integer NOT NULL,
    CONSTRAINT pk_canrover_normalisations PRIMARY KEY (tenant_id, message_id),
    CONSTRAINT uq_canrover_normalisation_order UNIQUE (tenant_id, turn_id),
    CONSTRAINT fk_canrover_normalisation_event FOREIGN KEY (tenant_id, message_id)
        REFERENCES ingestion.canrover_events (tenant_id, normalisation_id) ON DELETE RESTRICT,
    CONSTRAINT ck_canrover_normalisation CHECK (
        catalogue = '778f39368af46d84'
        AND context @> '{"version":1}' AND jsonb_typeof(equipment) = 'array'
        AND message_count BETWEEN 0 AND 131073
        AND (revision IS NULL OR (message_count > 0 AND revision @> '{"rev":1}'
            AND revision ?& ARRAY['frames', 'samples', 't0', 'tq', 'b', 'sq', 'history'])))
);
ALTER TABLE ingestion.canrover_events
    ADD CONSTRAINT fk_canrover_event_normalisation FOREIGN KEY (tenant_id, normalisation_id)
        REFERENCES ingestion.canrover_normalisations (tenant_id, message_id)
        ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED;
COMMENT ON TABLE ingestion.canrover_normalisations IS 'Immutable first decoded revision and post-turn open alarms. Replay the pinned context in turn order to recover all state.';
COMMENT ON COLUMN ingestion.canrover_normalisations.context IS 'Versioned isolated evidence, selected time basis in Unix milliseconds and applicable template. Diagnostic witnesses have no measurements.';
COMMENT ON COLUMN ingestion.canrover_normalisations.revision IS 'Exact signed samples, units, qualities, frame provenance and resolved UTC acquisition milliseconds. NULL only for diagnostic gap witnesses.';

-- Delivery progress belongs to a separate consumer. Keep each logical
-- message immutable, including its event timestamp on broker retries.
CREATE TABLE ingestion.canrover_outbox (
    tenant_id text NOT NULL,
    message_id text NOT NULL,
    ordinal integer NOT NULL,
    kind text NOT NULL,
    body jsonb NOT NULL,
    CONSTRAINT pk_canrover_outbox PRIMARY KEY (tenant_id, message_id, ordinal),
    CONSTRAINT fk_canrover_outbox_normalisation FOREIGN KEY (tenant_id, message_id)
        REFERENCES ingestion.canrover_normalisations (tenant_id, message_id) ON DELETE RESTRICT,
    CONSTRAINT ck_canrover_outbox CHECK (
        ordinal >= 0 AND jsonb_typeof(body) = 'object'
        AND ((kind = 'tlm' AND ordinal = 0 AND body @> '{"rev":1}')
            OR (kind = 'alm' AND body @> '{"by":"equip"}' AND body ?& ARRAY['aid', 'st', 't'])
            OR (kind = 'evt' AND body @> '{"k":"data.unknown_id"}' AND body ?& ARRAY['t', 'd'])))
);
COMMENT ON TABLE ingestion.canrover_outbox IS 'Pending normaliser messages, ordered per device by turn_id then zero-based ordinal. The normaliser owns transport encoding and publication time.';
COMMENT ON COLUMN ingestion.canrover_outbox.body IS 'Version 1 logical message. Decimal quantities retain exact base-ten text. No device receipt or transport rights.';

-- Check both sides at commit. Unique ordinals in range and an exact count
-- prove a contiguous outbox, including a zero-effect diagnostic turn.
CREATE FUNCTION ingestion.check_canrover_normalisation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM ingestion.canrover_events e
        WHERE e.tenant_id = NEW.tenant_id AND e.normalisation_id = NEW.message_id
            AND (e.requires_work IS NULL) = (NEW.revision IS NOT NULL)
    ) OR (SELECT count(*) FROM ingestion.canrover_outbox o
        WHERE o.tenant_id = NEW.tenant_id AND o.message_id = NEW.message_id) <> NEW.message_count THEN
        RAISE EXCEPTION 'Incomplete CANRover normalisation' USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END;
$$;
COMMENT ON FUNCTION ingestion.check_canrover_normalisation() IS 'Require the original revision and all declared messages at the outer commit.';
CREATE CONSTRAINT TRIGGER canrover_normalisation_complete AFTER INSERT ON ingestion.canrover_normalisations
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION ingestion.check_canrover_normalisation();

-- Reject additions outside the envelope, including after the first commit.
CREATE FUNCTION ingestion.guard_canrover_outbox() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM ingestion.canrover_normalisations n
        WHERE n.tenant_id = NEW.tenant_id AND n.message_id = NEW.message_id
            AND NEW.ordinal < n.message_count
            AND (NEW.kind = 'tlm') = (NEW.ordinal = 0 AND n.revision IS NOT NULL)
            AND (NEW.kind <> 'tlm' OR NEW.body = n.revision)
    ) THEN
        RAISE EXCEPTION 'Inconsistent CANRover message' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
COMMENT ON FUNCTION ingestion.guard_canrover_outbox() IS 'Pin telemetry to the exact first revision and bound all ordinals.';
CREATE TRIGGER canrover_outbox_guard BEFORE INSERT ON ingestion.canrover_outbox
    FOR EACH ROW EXECUTE FUNCTION ingestion.guard_canrover_outbox();
-- Preserve both projections across consumer outages and replays.
CREATE TRIGGER canrover_normalisations_immutable BEFORE UPDATE OR DELETE ON ingestion.canrover_normalisations
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
CREATE TRIGGER canrover_outbox_immutable BEFORE UPDATE OR DELETE ON ingestion.canrover_outbox
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
