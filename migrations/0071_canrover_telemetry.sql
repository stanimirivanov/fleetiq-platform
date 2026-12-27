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

-- A known boot ends at the latest frame, including an unknown CAN ID.
-- Validate the offsets consumed by clock resolution at the write boundary.
-- A position-only batch has span zero. SQL NULL denotes unusable evidence.
CREATE FUNCTION ingestion.canrover_frame_span(frames jsonb) RETURNS bigint
LANGUAGE plpgsql IMMUTABLE STRICT AS $$
DECLARE
    frame jsonb;
    span bigint := 0;
BEGIN
    IF jsonb_typeof(frames) <> 'array' OR jsonb_array_length(frames) > 1200 THEN
        RETURN NULL;
    END IF;
    FOR frame IN SELECT value FROM jsonb_array_elements(frames) LOOP
        IF (jsonb_typeof(frame->'dt') = 'number' AND (frame->>'dt') ~ '^[0-9]{1,10}$') IS NOT TRUE THEN
            RETURN NULL;
        END IF;
        span := greatest(span, (frame->>'dt')::bigint);
        IF span > 4294967295 THEN
            RETURN NULL;
        END IF;
    END LOOP;
    RETURN span;
END;
$$;
COMMENT ON FUNCTION ingestion.canrover_frame_span(jsonb) IS 'Maximum original u32 offset in milliseconds for at most 1200 battery frames. NULL rejects unverified input.';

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
    frame_span_ms bigint GENERATED ALWAYS AS (ingestion.canrover_frame_span(revision->'frames')) STORED,
    message_count integer NOT NULL,
    CONSTRAINT pk_canrover_normalisations PRIMARY KEY (tenant_id, message_id),
    CONSTRAINT uq_canrover_normalisation_order UNIQUE (tenant_id, turn_id),
    CONSTRAINT fk_canrover_normalisation_event FOREIGN KEY (tenant_id, message_id)
        REFERENCES ingestion.canrover_events (tenant_id, normalisation_id) ON DELETE RESTRICT,
    CONSTRAINT ck_canrover_normalisation CHECK (
        catalogue = '778f39368af46d84'
        AND context @> '{"version":1,"worker":{"turn":{"identity":null}}}'
        AND context#>'{worker,turn,state}' IS NOT DISTINCT FROM '[]'::jsonb
        AND context#>'{worker,turn,replies}' IS NOT DISTINCT FROM '[]'::jsonb
        AND context ?& ARRAY['artifact','resolution','template']
        AND jsonb_typeof(context->'artifact') = 'array'
        AND jsonb_array_length(context->'artifact') = 32
        AND jsonb_typeof(context->'template') IN ('object','null')
        AND (context->'worker') ? 'execution'
        AND jsonb_array_length(context#>'{worker,execution}') = 32
        AND (context#>'{worker,turn}') ?& ARRAY['consumed','outputs']
        AND jsonb_typeof(context#>'{worker,turn,outputs}') = 'array'
        AND jsonb_typeof(context#>'{worker,turn,consumed}') = 'number'
        AND (context#>>'{worker,turn,consumed}')::integer BETWEEN 1 AND 16384
        AND jsonb_typeof(equipment) = 'array'
        -- At most one revision, 65,536 timeline decisions and no more
        -- than 65,536 newly reported IDs (grouped before publication).
        AND message_count BETWEEN 0 AND 131073
        AND ((revision IS NULL AND context @> '{"resolution":null,"template":null}'
                AND context#>'{worker,turn,outputs}' IS NOT DISTINCT FROM '[]'::jsonb)
            OR (revision IS NOT NULL AND message_count > 0 AND frame_span_ms IS NOT NULL
                AND revision @> '{"mt":"tlm","rev":1,"src":"a1","bus":0,"cat":"778f39368af46d84"}'
                AND revision ?& ARRAY['frames','samples','lost','t0','tq','b','sq','history','pos_cbor']
                AND jsonb_typeof(revision->'frames') = 'array'
                AND jsonb_typeof(revision->'samples') = 'array'
                AND jsonb_typeof(revision->'lost') = 'array'
                AND jsonb_typeof(revision->'history') = 'boolean'
                AND jsonb_typeof(revision->'tq') = 'object'
                AND jsonb_typeof(revision->'t0') = 'number'
                AND (revision->>'t0')::bigint BETWEEN 1577836800000 AND 4102444800000
                AND (jsonb_array_length(revision->'frames') > 0 OR jsonb_typeof(revision->'pos_cbor') = 'array')
                AND jsonb_typeof(context->'resolution') = 'object'
                AND (context->'resolution') ?& ARRAY['t0','basis']
                AND context#>'{resolution,t0}' = revision->'t0'
                AND (context#>>'{resolution,basis,source}' IN ('device','anchored','estimated')) IS TRUE)))
);
ALTER TABLE ingestion.canrover_events
    ADD CONSTRAINT fk_canrover_event_normalisation FOREIGN KEY (tenant_id, normalisation_id)
        REFERENCES ingestion.canrover_normalisations (tenant_id, message_id)
        ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED;
COMMENT ON TABLE ingestion.canrover_normalisations IS 'Immutable first decoded revision and post-turn open alarms. Replay the pinned context in turn order to recover all state.';
COMMENT ON COLUMN ingestion.canrover_normalisations.frame_span_ms IS 'Verified maximum offset in milliseconds, zero for position alone and NULL for a diagnostic. Add only to a known batch base.';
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
        AND (body->>'mt' = kind) IS TRUE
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
            AND (NEW.revision IS NULL OR NEW.revision @> jsonb_build_object(
                'b', e.boot, 'sq', e.ring_sequence, 'history', e.history))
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


-- Extend the previous-boot bound of 0070 for the first telemetry writer.
-- Retain its signature, snapshot, caller privileges and all clock checks.
CREATE OR REPLACE FUNCTION ingestion.canrover_batch_time(
    p_tenant text, p_device text, p_org text, p_did text, p_boot bigint,
    p_clock text, p_source bigint, p_age bigint, p_received bigint,
    p_provisioned bigint, p_offsets bigint[])
RETURNS TABLE (
    time_basis text, t0 bigint, lo bigint, hi bigint, anchor_sequence bigint,
    clock_source text, source_ms bigint, clock_age_seconds bigint,
    received_at_ms bigint, offsets_ms bigint[], sample_ms bigint[])
LANGUAGE plpgsql STABLE AS $$
DECLARE
    utc_min CONSTANT bigint := 1577836800000;
    utc_max CONSTANT bigint := 4102444800000;
    origin bigint;
    span bigint;
BEGIN
    -- Every offset occupies at least one byte of a bounded publication.
    -- Reject the whole request on bad input, never a partial frame list.
    IF p_tenant IS NULL OR p_device IS NULL OR p_org IS NULL OR p_did IS NULL
        OR p_boot IS NULL OR p_boot NOT BETWEEN 1 AND 4294967295
        OR p_received IS NULL OR p_received < 0 OR p_source IS NULL
        OR p_offsets IS NULL OR cardinality(p_offsets) > 16384
        OR array_ndims(p_offsets) > 1 OR array_lower(p_offsets, 1) <> 1
        OR EXISTS (SELECT 1 FROM unnest(p_offsets) dt WHERE dt IS NULL OR dt NOT BETWEEN 0 AND 4294967295)
    THEN
        RETURN;
    END IF;
    SELECT coalesce(max(dt), 0) INTO span FROM unnest(p_offsets) dt;
    IF p_clock IN ('gnss', 'ntp') AND p_source BETWEEN utc_min AND utc_max
        AND p_age BETWEEN 0 AND 4294967295 THEN
        time_basis := 'utc';
        t0 := p_source;
    ELSIF p_clock = 'none' AND p_source BETWEEN 0 AND 4294967295 AND p_age IS NULL THEN
        SELECT c.origin_ms, c.anchor_sequence INTO origin, anchor_sequence
        FROM ingestion.canrover_boot_clocks c
        WHERE c.tenant_id = p_tenant AND c.device_asset_id = p_device
            AND c.org = p_org AND c.did = p_did AND c.boot = p_boot;
        IF FOUND THEN
            IF origin IS NULL THEN
                RETURN;
            END IF;
            time_basis := 'anchored';
            t0 := origin + p_source;
        ELSE
            -- Only neighboring known boots bound the estimate. A proven
            -- boot origin can predate its first observed acquisition.
            -- The last acquisition of a known batch is its final frame,
            -- including for a formerly estimated boot with a late anchor.
            -- Never use the original estimate as a known acquisition.
            SELECT greatest(a.acquisition_ms + coalesce(n.frame_span_ms, 0), a.anchor_t) INTO lo
            FROM ingestion.canrover_acquisition_times a
                LEFT JOIN ingestion.canrover_normalisations n USING (tenant_id, message_id)
            WHERE a.tenant_id = p_tenant AND a.device_asset_id = p_device
                AND a.org = p_org AND a.did = p_did AND a.boot < p_boot
                AND (a.acquisition_ms IS NOT NULL OR a.anchor_t IS NOT NULL)
            ORDER BY a.boot DESC, greatest(a.acquisition_ms + coalesce(n.frame_span_ms, 0), a.anchor_t) DESC
            LIMIT 1;
            lo := coalesce(lo, p_provisioned);
            SELECT least(a.acquisition_ms, a.origin_ms, a.anchor_t) INTO hi
            FROM ingestion.canrover_acquisition_times a
            WHERE a.tenant_id = p_tenant AND a.device_asset_id = p_device
                AND a.org = p_org AND a.did = p_did AND a.boot > p_boot
                AND (a.acquisition_ms IS NOT NULL OR a.anchor_t IS NOT NULL)
            ORDER BY a.boot, least(a.acquisition_ms, a.origin_ms, a.anchor_t)
            LIMIT 1;
            hi := least(hi, p_received);
            IF lo IS NULL OR lo NOT BETWEEN utc_min AND utc_max
                OR hi NOT BETWEEN utc_min AND utc_max OR lo + span > hi THEN
                RETURN;
            END IF;
            -- Move the entire window back together to keep even its last
            -- frame inside the interval. Never change or collapse offsets.
            time_basis := 'est';
            t0 := least(lo + p_source, hi - span);
        END IF;
    ELSE
        RETURN;
    END IF;
    IF t0 NOT BETWEEN utc_min AND utc_max OR t0 + span > utc_max THEN
        RETURN;
    END IF;
    clock_source := p_clock;
    source_ms := p_source;
    clock_age_seconds := p_age;
    received_at_ms := p_received;
    offsets_ms := p_offsets;
    sample_ms := ARRAY(SELECT t0 + dt FROM unnest(p_offsets) WITH ORDINALITY AS f(dt, n) ORDER BY n);
    RETURN NEXT;
END;
$$;
