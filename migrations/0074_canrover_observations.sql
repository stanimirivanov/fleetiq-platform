-- CANRover v1 observations feed the existing tenant-owned semantic queue.
-- Drain writers and workers before installing the handoff. Keep the original
-- raw message, isolated proposal and clock evidence on the normaliser ledger.
-- Exclusive locks cover the replacement primary index and FK validation.
-- Constant column defaults avoid table rewrites. Backfill the bounded pilot
-- revisions under the migration transaction. Preserve this ledger on rollback.

-- Original decoding remains revision 1. Later results require an immutable
-- correction of the same accepted input. The output key reserves 2048 slots
-- per revision for the at-most-1200 verified outputs, keeping history,
-- provenance tokens and archived identities stable without extra custody.
ALTER TABLE ingestion.decoded_observations
    DROP CONSTRAINT fk_decoded_observations_result,
    ADD COLUMN decoded_revision integer NOT NULL DEFAULT 1,
    ADD COLUMN acquisition_basis text,
    ADD COLUMN acquisition_at_ms bigint,
    ADD CONSTRAINT ck_decoded_acquisition CHECK (
        (acquisition_basis IS NULL AND acquisition_at_ms IS NULL)
        OR (acquisition_basis IS NOT NULL AND acquisition_basis IN ('estimated','anchored')
            AND acquisition_at_ms IS NOT NULL AND acquisition_at_ms BETWEEN 1577836800000 AND 4102444800000
            AND device_recorded_at_ms IS NULL)),
    ADD CONSTRAINT ck_decoded_output_revision CHECK (
        decoded_revision = 1 OR (decoded_revision > 1
            AND output_index / 2048 = decoded_revision - 1 AND output_index % 2048 < 1200));
ALTER TABLE ingestion.decoded_message_results
    ADD COLUMN decoded_revision integer NOT NULL DEFAULT 1,
    ADD COLUMN canrover_message_id text,
    ADD COLUMN correction_rev integer,
    DROP CONSTRAINT pk_decoded_message_results,
    ADD CONSTRAINT pk_decoded_message_results PRIMARY KEY
        (tenant_id, message_id, protocol_package_id, protocol_package_version, decoded_revision),
    ADD CONSTRAINT ck_decoded_result_revision CHECK (
        (canrover_message_id IS NULL AND decoded_revision = 1 AND correction_rev IS NULL)
        OR (canrover_message_id IS NOT DISTINCT FROM message_id AND observation_count <= 1200
            AND decoded_revision BETWEEN 1 AND 2097152
            AND correction_rev IS NOT DISTINCT FROM nullif(decoded_revision, 1))),
    ADD CONSTRAINT fk_decoded_result_canrover
        FOREIGN KEY (tenant_id, canrover_message_id)
        REFERENCES ingestion.canrover_normalisations (tenant_id, message_id) ON DELETE RESTRICT,
    ADD CONSTRAINT fk_decoded_result_correction
        FOREIGN KEY (tenant_id, message_id, correction_rev)
        REFERENCES ingestion.canrover_corrections (tenant_id, message_id, rev) ON DELETE RESTRICT;
ALTER TABLE ingestion.decoded_observations
    ADD CONSTRAINT fk_decoded_observations_result FOREIGN KEY
        (tenant_id, message_id, protocol_package_id, protocol_package_version, decoded_revision)
        REFERENCES ingestion.decoded_message_results
        (tenant_id, message_id, protocol_package_id, protocol_package_version, decoded_revision)
        ON DELETE NO ACTION;
COMMENT ON COLUMN ingestion.decoded_message_results.decoded_revision IS 'Immutable decode number. Revision 1 retains the original package result and count.';
COMMENT ON COLUMN ingestion.decoded_message_results.canrover_message_id IS 'Same message for a verified battery revision. NULL for ordinary decodes.';
COMMENT ON COLUMN ingestion.decoded_message_results.correction_rev IS 'NULL for original results. Later results pin the exact same-tenant CANRover correction.';
COMMENT ON COLUMN ingestion.decoded_observations.decoded_revision IS 'Exact result marker for the accepted message and pinned package.';
COMMENT ON COLUMN ingestion.decoded_observations.output_index IS 'Zero-based emission ordinal for ordinary results. CANRover reserves 2048 positions per revision and uses (decoded_revision - 1) * 2048 + zero-based emission ordinal.';
COMMENT ON COLUMN ingestion.decoded_observations.acquisition_basis IS 'UTC conversion of boot-relative acquisition. NULL for ordinary decodes and direct device UTC.';
COMMENT ON COLUMN ingestion.decoded_observations.acquisition_at_ms IS 'Resolved frame acquisition in Unix milliseconds. Never a replacement for the device timestamp.';

-- Preserve policy 1 for every existing source. Policy 2 requires a pinned
-- clock resolution for the same immutable output.
ALTER TABLE history.semantic_work
    DROP CONSTRAINT semantic_work_policy_version_check,
    DROP CONSTRAINT ck_semantic_work_basis,
    ADD CONSTRAINT ck_semantic_work_basis CHECK (
        (policy_version = 1 AND event_time_basis IN ('device_recorded','received_at'))
        OR (policy_version = 2 AND event_time_basis IN ('estimated','anchored')));
ALTER TABLE history.asset_property_changes
    DROP CONSTRAINT ck_asset_property_changes_event_time_basis,
    ADD CONSTRAINT ck_asset_property_changes_event_time_basis CHECK (
        event_time_basis IN ('device_recorded','received_at','estimated','anchored'));
COMMENT ON TABLE history.semantic_work IS 'Recoverable interpretation of an exact decoded output. Policy 2 pins resolved boot time. Policy 1 retains device or receipt time.';
COMMENT ON COLUMN history.asset_property_changes.event_time_basis IS 'Explicit device, receipt, estimated or anchored acquisition. Resolutions require the exact matching source conversion.';

CREATE OR REPLACE FUNCTION history.enqueue_semantic_observation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO history.semantic_work (
        tenant_id, message_id, protocol_package_id, protocol_package_version,
        output_index, policy_version, event_time_basis, known_at_ms)
    VALUES (NEW.tenant_id, NEW.message_id, NEW.protocol_package_id,
        NEW.protocol_package_version, NEW.output_index,
        CASE WHEN NEW.acquisition_basis IS NULL THEN 1 ELSE 2 END,
        coalesce(NEW.acquisition_basis,
            CASE WHEN NEW.device_recorded_at_ms IS NULL THEN 'received_at' ELSE 'device_recorded' END),
        floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint);
    RETURN NEW;
END;
$$;
COMMENT ON FUNCTION history.enqueue_semantic_observation() IS 'Atomically enqueue each immutable decoded output with its explicit event time policy.';

-- Ordinary results retain the time choices from 0027. Every CANRover
-- interpretation pins both event and binding time to the frame acquisition,
-- including on an independently requested replay.
CREATE OR REPLACE FUNCTION history.check_asset_property_change_lineage()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM ingestion.decoded_observations AS observation
        JOIN ingestion.decoded_message_results AS result
          USING (tenant_id, message_id, protocol_package_id,
                 protocol_package_version, decoded_revision)
        JOIN ingestion.accepted_messages AS message
          USING (tenant_id, message_id, protocol_package_id,
                 protocol_package_version)
        JOIN metadata.signal_binding_revisions AS binding
          ON binding.tenant_id = observation.tenant_id
         AND binding.binding_id = NEW.binding_id
         AND binding.revision = NEW.binding_revision
        JOIN metadata.property_definitions AS property
          ON property.tenant_id = binding.tenant_id
         AND property.property_id = binding.target_property_id
         AND property.version = binding.target_property_version
        WHERE observation.tenant_id = NEW.tenant_id
          AND observation.message_id = NEW.message_id
          AND observation.protocol_package_id = NEW.protocol_package_id
          AND observation.protocol_package_version = NEW.protocol_package_version
          AND observation.output_index = NEW.output_index
          AND message.device_asset_id = binding.source_device_asset_id
          AND observation.endpoint_id = binding.source_endpoint_id
          AND observation.signal_id = binding.source_signal_id
          AND property.value_kind = observation.value_kind
          AND property.canonical_unit IS NOT DISTINCT FROM observation.source_unit
          AND binding.recorded_at_ms <= NEW.resolution_known_at_ms
          AND binding.effective_start_ms <= NEW.resolution_effective_at_ms
          AND (binding.effective_end_ms IS NULL
               OR NEW.resolution_effective_at_ms < binding.effective_end_ms)
          AND NOT EXISTS (
              SELECT 1
              FROM metadata.signal_binding_revisions AS later
              WHERE later.tenant_id = binding.tenant_id
                AND later.binding_id = binding.binding_id
                AND later.revision > binding.revision
                AND later.recorded_at_ms <= NEW.resolution_known_at_ms
          )
          AND (
              (result.canrover_message_id IS NULL AND (
                  (NEW.event_time_basis = 'device_recorded'
                   AND observation.device_recorded_at_ms = NEW.event_at_ms)
                  OR (NEW.event_time_basis = 'received_at'
                      AND message.received_at_ms = NEW.event_at_ms)))
              OR (result.canrover_message_id IS NOT NULL
                  AND NEW.event_time_basis = coalesce(observation.acquisition_basis, 'device_recorded')
                  AND NEW.event_at_ms = coalesce(observation.acquisition_at_ms, observation.device_recorded_at_ms)
                  AND NEW.resolution_effective_at_ms = NEW.event_at_ms)
          )
    ) THEN
        RAISE EXCEPTION 'Asset property change lineage is inconsistent'
            USING ERRCODE = '23514',
                  CONSTRAINT = 'ck_asset_property_change_lineage';
    END IF;
    RETURN NEW;
END;
$$;

-- A position-only or all-null batch has a marker but no observations.
-- The same marker trigger covers in-flight decodes and historical seeding.
CREATE FUNCTION ingestion.publish_canrover_observations() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    body jsonb;
    outputs jsonb;
    basis text;
    written integer;
BEGIN
    IF NEW.decoded_revision = 1 THEN
        SELECT n.revision, n.context#>'{worker,turn,outputs}', n.context#>>'{resolution,basis,source}'
        INTO STRICT body, outputs, basis
        FROM ingestion.canrover_normalisations n
        WHERE n.tenant_id = NEW.tenant_id AND n.message_id = NEW.message_id
            AND n.revision IS NOT NULL;
    ELSE
        SELECT c.body, c.context#>'{worker,turn,outputs}', c.context#>>'{resolution,basis,source}'
        INTO STRICT body, outputs, basis
        FROM ingestion.canrover_corrections c
        WHERE c.tenant_id = NEW.tenant_id AND c.message_id = NEW.message_id
            AND c.rev = NEW.decoded_revision;
    END IF;
    IF NEW.observation_count <> jsonb_array_length(outputs) OR NEW.observation_count <> (
        SELECT count(*) FROM jsonb_array_elements(body->'samples') s WHERE s->'v' <> 'null'::jsonb
    ) THEN
        RAISE EXCEPTION 'CANRover observation count mismatch' USING ERRCODE = '23514';
    END IF;

    -- Nulls and sparse loss reports are evidence only. Pair each remaining
    -- sample with its verified worker output in original emission order.
    WITH samples AS (
        SELECT s, row_number() OVER (ORDER BY n) AS position
        FROM jsonb_array_elements(body->'samples') WITH ORDINALITY AS sample(s, n)
        WHERE s->'v' <> 'null'::jsonb
    )
    INSERT INTO ingestion.decoded_observations (
        tenant_id, message_id, protocol_package_id, protocol_package_version,
        decoded_revision, output_index, endpoint_id, signal_id, device_recorded_at_ms,
        acquisition_basis, acquisition_at_ms, value_kind, value_integer, value_decimal, source_unit, quality)
    SELECT NEW.tenant_id, NEW.message_id, NEW.protocol_package_id, NEW.protocol_package_version,
        NEW.decoded_revision, (NEW.decoded_revision - 1)::bigint * 2048 + position - 1,
        o->>'endpoint', o->>'signal', (o->>'time')::bigint, nullif(basis, 'device'),
        CASE WHEN basis <> 'device' THEN (body->>'t0')::bigint + (s->>'dt')::bigint END,
        CASE WHEN o->'value' ? 'Integer' THEN 'integer' ELSE 'decimal' END,
        (o#>>'{value,Integer}')::bigint, (o#>>'{value,Decimal}')::numeric, o->>'unit', o->>'quality'
    FROM samples
        JOIN jsonb_array_elements(outputs) WITH ORDINALITY AS proposal(o, position) USING (position)
    WHERE o->>'endpoint' = body->>'src' AND o->>'signal' = s->>'key' AND o->>'unit' = s->>'unit'
        AND o->>'quality' = CASE s->>'q' WHEN '0' THEN 'good' WHEN '4' THEN 'uncertain' END
        AND coalesce(o#>'{value,Integer}', o#>'{value,Decimal}') = s->'v'
        AND ((basis = 'device' AND (o->>'time')::bigint = (body->>'t0')::bigint + (s->>'dt')::bigint)
            OR (basis IN ('estimated','anchored') AND o->'time' = 'null'::jsonb))
        AND (body->'frames'->((s->>'frame')::integer))->'dt' = s->'dt';
    GET DIAGNOSTICS written = ROW_COUNT;
    IF written <> NEW.observation_count THEN
        RAISE EXCEPTION 'Incomplete CANRover observations' USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END;
$$;
COMMENT ON FUNCTION ingestion.publish_canrover_observations() IS 'Publish each verified CANRover battery value with its own frame acquisition UTC in Unix milliseconds.';

-- Generic decoders keep their own complete batch writer.
CREATE TRIGGER publish_canrover_observations AFTER INSERT ON ingestion.decoded_message_results
    FOR EACH ROW WHEN (NEW.canrover_message_id IS NOT NULL)
    EXECUTE FUNCTION ingestion.publish_canrover_observations();

-- Extra positions cannot be attached to a completed CANRover revision,
-- including the first revision where ordinary decoders allow the full u32.
CREATE FUNCTION ingestion.check_canrover_output_positions() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM inserted o JOIN ingestion.decoded_message_results d USING
            (tenant_id, message_id, protocol_package_id, protocol_package_version, decoded_revision)
        WHERE (d.canrover_message_id IS NULL AND o.acquisition_basis IS NOT NULL)
            OR (d.canrover_message_id IS NOT NULL
                AND (o.output_index / 2048 <> d.decoded_revision - 1
                    OR o.output_index % 2048 >= d.observation_count))
    ) THEN
        RAISE EXCEPTION 'Unexpected CANRover output position' USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END;
$$;
COMMENT ON FUNCTION ingestion.check_canrover_output_positions() IS 'Limit each complete battery result to the reserved positions in its immutable marker.';

-- Validate a whole insert together without looking up each output separately.
CREATE TRIGGER canrover_output_positions AFTER INSERT ON ingestion.decoded_observations
    REFERENCING NEW TABLE AS inserted FOR EACH STATEMENT
    EXECUTE FUNCTION ingestion.check_canrover_output_positions();

-- Pin the original accepted package, including on historical corrections.
CREATE FUNCTION ingestion.record_canrover_decode() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    rev integer := 1;
BEGIN
    IF TG_TABLE_NAME = 'canrover_corrections' THEN
        rev := NEW.rev;
    END IF;
    INSERT INTO ingestion.decoded_message_results (
        tenant_id, message_id, protocol_package_id, protocol_package_version,
        observation_count, decoded_revision, canrover_message_id, correction_rev)
    SELECT tenant_id, message_id, protocol_package_id, protocol_package_version,
        jsonb_array_length(NEW.context#>'{worker,turn,outputs}'), rev, message_id, nullif(rev, 1)
    FROM ingestion.accepted_messages
    WHERE tenant_id = NEW.tenant_id AND message_id = NEW.message_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'Missing CANRover decoded marker' USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END;
$$;
COMMENT ON FUNCTION ingestion.record_canrover_decode() IS 'Record one decoded result per committed CANRover interpretation without additional raw receipts.';

-- A diagnostic has no battery revision. Retries produce no new work.
CREATE TRIGGER canrover_first_observations AFTER INSERT ON ingestion.canrover_normalisations
    FOR EACH ROW WHEN (NEW.revision IS NOT NULL)
    EXECUTE FUNCTION ingestion.record_canrover_decode();
CREATE TRIGGER canrover_corrected_observations AFTER INSERT ON ingestion.canrover_corrections
    FOR EACH ROW EXECUTE FUNCTION ingestion.record_canrover_decode();

-- First attribution of already committed pilot batches uses the knowledge
-- available at enqueue. Keep raw receipts and delivery cursors unchanged.
INSERT INTO ingestion.decoded_message_results (
    tenant_id, message_id, protocol_package_id, protocol_package_version,
    observation_count, decoded_revision, canrover_message_id, correction_rev)
SELECT m.tenant_id, m.message_id, m.protocol_package_id, m.protocol_package_version,
    r.observations, r.rev, m.message_id, nullif(r.rev, 1)
FROM ingestion.accepted_messages m
    JOIN (
        SELECT tenant_id, message_id, 1 AS rev,
            jsonb_array_length(context#>'{worker,turn,outputs}') AS observations
        FROM ingestion.canrover_normalisations WHERE revision IS NOT NULL
        UNION ALL
        SELECT tenant_id, message_id, rev, jsonb_array_length(context#>'{worker,turn,outputs}')
        FROM ingestion.canrover_corrections
    ) r USING (tenant_id, message_id);
