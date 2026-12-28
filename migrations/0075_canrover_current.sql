-- Only the newest committed CANRover interpretation participates in current
-- state. Keep every earlier interpretation available to tenant history.
-- Quiesce ingestion and projection for table locks and index creation.
-- No data rewrite or replay. Apply with 0074 before restarting either writer.

-- A correction can move the sole winner off an asset, even to an unresolved
-- slot. Revisit that exact pointer without counting its history a second time.
ALTER TABLE projection.pending_changes
    ADD COLUMN reconsider boolean NOT NULL DEFAULT FALSE;
COMMENT ON COLUMN projection.pending_changes.reconsider IS 'Recompute a superseded winner. Only first processing of a history identity advances processed_count.';

-- PostgreSQL needs a column update to fence an older rebuild snapshot.
-- Keep the correction writer away from progress counters and scheduling.
ALTER TABLE projection.tenant_heads
    ADD COLUMN runtime_lock_guard boolean GENERATED ALWAYS AS (true) VIRTUAL;
COMMENT ON COLUMN projection.tenant_heads.runtime_lock_guard IS 'Column-level UPDATE for a correction fence without granting progress changes.';

-- The pending-queue hot-source check needs FOR SHARE on immutable history.
ALTER TABLE history.asset_property_changes
    ADD COLUMN runtime_lock_guard boolean GENERATED ALWAYS AS (true) VIRTUAL;
COMMENT ON COLUMN history.asset_property_changes.runtime_lock_guard IS 'Column-level UPDATE for a hot-source lock without granting edits to evidence.';

-- A correction targets one accepted batch, independent of the tenant fleet size.
CREATE INDEX ix_current_properties_batch ON projection.current_properties (tenant_id, message_id);

-- Serialize with incremental publication. Touching the head also fences a
-- repeatable-read rebuild whose snapshot predates the new interpretation.
CREATE FUNCTION projection.reconsider_decoded_result() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO projection.tenant_heads (tenant_id) VALUES (NEW.tenant_id)
    ON CONFLICT (tenant_id) DO UPDATE SET runtime_lock_guard = DEFAULT;
    INSERT INTO projection.pending_changes (
        tenant_id, message_id, protocol_package_id, protocol_package_version,
        output_index, binding_id, binding_revision, event_time_basis, reconsider)
    SELECT tenant_id, message_id, protocol_package_id, protocol_package_version,
        output_index, binding_id, binding_revision, event_time_basis, TRUE
    FROM projection.current_properties
    WHERE tenant_id = NEW.tenant_id AND message_id = NEW.message_id
    ON CONFLICT ON CONSTRAINT pk_projection_pending_changes DO NOTHING;
    RETURN NULL;
END;
$$;
COMMENT ON FUNCTION projection.reconsider_decoded_result() IS 'Enqueue previous current winners even if no replacement can be bound.';

-- Initial results use the ordinary history handoff exclusively.
CREATE TRIGGER reconsider_decoded_result AFTER INSERT ON ingestion.decoded_message_results
    FOR EACH ROW WHEN (NEW.decoded_revision > 1)
    EXECUTE FUNCTION projection.reconsider_decoded_result();

-- Filter superseded decodes before event-time ordering. An earlier estimate
-- may finish semantic processing last or have a later event timestamp.
CREATE VIEW projection.eligible_changes WITH (security_invoker = true) AS
SELECT h.tenant_id, h.message_id, h.protocol_package_id, h.protocol_package_version,
    h.output_index, h.binding_id, h.binding_revision, h.event_time_basis,
    b.target_asset_id AS asset_id, b.target_property_id AS property_id,
    b.target_property_version AS property_version, h.event_at_ms
FROM history.asset_property_changes h
    JOIN metadata.signal_binding_revisions b ON b.tenant_id = h.tenant_id
        AND b.binding_id = h.binding_id AND b.revision = h.binding_revision
WHERE h.event_at_ms IS NOT NULL AND NOT EXISTS (
    SELECT 1 FROM ingestion.decoded_message_results d
    WHERE d.tenant_id = h.tenant_id AND d.message_id = h.message_id
        AND d.protocol_package_id = h.protocol_package_id
        AND d.protocol_package_version = h.protocol_package_version
        AND d.decoded_revision > 1 + h.output_index / 2048
);
COMMENT ON VIEW projection.eligible_changes IS 'Hot interpretations of the highest committed decode for incremental publication and rebuild.';

-- Keep the 0037 batch bound and ordering. Only an invalidated current pointer
-- needs a search for the best already processed alternative on its own target.
CREATE OR REPLACE FUNCTION projection.project_next()
RETURNS TABLE (applied_count bigint)
LANGUAGE plpgsql AS $$
DECLARE
    selected_tenant text;
    selected bigint[];
    consumed bigint;
    first_pass bigint;
BEGIN
    SELECT t.tenant_id INTO selected_tenant
    FROM metadata.tenants t JOIN projection.tenant_heads h USING (tenant_id)
    WHERE t.is_active AND EXISTS (
        SELECT 1 FROM projection.pending_changes q WHERE q.tenant_id = t.tenant_id)
    ORDER BY h.last_served_at, t.tenant_id COLLATE "C"
    FOR SHARE OF t SKIP LOCKED FOR UPDATE OF h SKIP LOCKED LIMIT 1;
    IF selected_tenant IS NULL THEN RETURN; END IF;

    selected := ARRAY(
        SELECT queue_id FROM projection.pending_changes WHERE tenant_id = selected_tenant
        ORDER BY queue_id LIMIT 100);
    DELETE FROM projection.current_properties c
    USING projection.pending_changes q
    WHERE q.tenant_id = selected_tenant AND q.queue_id = ANY (selected) AND q.reconsider
        AND c.tenant_id = q.tenant_id AND c.message_id = q.message_id
        AND c.protocol_package_id = q.protocol_package_id
        AND c.protocol_package_version = q.protocol_package_version
        AND c.output_index = q.output_index AND c.binding_id = q.binding_id
        AND c.binding_revision = q.binding_revision AND c.event_time_basis = q.event_time_basis;

    WITH removed AS (
        DELETE FROM projection.pending_changes
        WHERE tenant_id = selected_tenant AND queue_id = ANY (selected)
        RETURNING *
    ), choices AS (
        SELECT e.* FROM removed r JOIN projection.eligible_changes e USING
            (tenant_id, message_id, protocol_package_id, protocol_package_version,
             output_index, binding_id, binding_revision, event_time_basis)
        UNION ALL
        SELECT e.*
        FROM removed r
            JOIN metadata.signal_binding_revisions b ON b.tenant_id = r.tenant_id
                AND b.binding_id = r.binding_id AND b.revision = r.binding_revision
            JOIN projection.eligible_changes e ON e.tenant_id = r.tenant_id
                AND e.asset_id = b.target_asset_id AND e.property_id = b.target_property_id
                AND e.property_version = b.target_property_version
        WHERE r.reconsider AND NOT EXISTS (
            SELECT 1 FROM projection.pending_changes q
            WHERE q.tenant_id = e.tenant_id AND q.message_id = e.message_id
                AND q.protocol_package_id = e.protocol_package_id
                AND q.protocol_package_version = e.protocol_package_version
                AND q.output_index = e.output_index AND q.binding_id = e.binding_id
                AND q.binding_revision = e.binding_revision AND q.event_time_basis = e.event_time_basis)
    ), candidates AS (
        SELECT DISTINCT ON (asset_id, property_id, property_version) *
        FROM choices
        ORDER BY asset_id, property_id, property_version, event_at_ms DESC,
            message_id COLLATE "C" DESC, protocol_package_id COLLATE "C" DESC,
            protocol_package_version COLLATE "C" DESC, output_index DESC,
            binding_id COLLATE "C" DESC, binding_revision DESC, event_time_basis COLLATE "C" DESC
    ), changed AS (
        INSERT INTO projection.current_properties AS incumbent (
            tenant_id, message_id, protocol_package_id, protocol_package_version,
            output_index, binding_id, binding_revision, event_time_basis,
            asset_id, property_id, property_version, event_at_ms)
        SELECT * FROM candidates
        ON CONFLICT (tenant_id, asset_id, property_id, property_version) DO UPDATE SET
            message_id = EXCLUDED.message_id, protocol_package_id = EXCLUDED.protocol_package_id,
            protocol_package_version = EXCLUDED.protocol_package_version,
            output_index = EXCLUDED.output_index, binding_id = EXCLUDED.binding_id,
            binding_revision = EXCLUDED.binding_revision, event_time_basis = EXCLUDED.event_time_basis,
            event_at_ms = EXCLUDED.event_at_ms
        WHERE (EXCLUDED.event_at_ms, EXCLUDED.message_id COLLATE "C",
               EXCLUDED.protocol_package_id COLLATE "C", EXCLUDED.protocol_package_version COLLATE "C",
               EXCLUDED.output_index, EXCLUDED.binding_id COLLATE "C",
               EXCLUDED.binding_revision, EXCLUDED.event_time_basis COLLATE "C")
            > (incumbent.event_at_ms, incumbent.message_id COLLATE "C",
               incumbent.protocol_package_id COLLATE "C", incumbent.protocol_package_version COLLATE "C",
               incumbent.output_index, incumbent.binding_id COLLATE "C",
               incumbent.binding_revision, incumbent.event_time_basis COLLATE "C")
    )
    SELECT count(*), count(*) FILTER (WHERE NOT reconsider)
    INTO consumed, first_pass FROM removed;
    IF consumed > 0 THEN
        UPDATE projection.tenant_heads SET revision = revision + 1,
            processed_count = processed_count + first_pass, last_served_at = clock_timestamp()
        WHERE tenant_id = selected_tenant;
        RETURN QUERY SELECT consumed;
    END IF;
END;
$$;

-- Rebuild retains the 0056 hot-only policy and counts all historical evidence.
CREATE OR REPLACE FUNCTION projection.rebuild_current(selected_tenant text) RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
    IF current_setting('transaction_isolation') NOT IN ('repeatable read', 'serializable') THEN
        RAISE EXCEPTION 'Rebuild requires a consistent transaction' USING ERRCODE = '25001';
    END IF;
    PERFORM 1 FROM metadata.tenants WHERE tenant_id = selected_tenant AND is_active FOR SHARE;
    IF NOT FOUND THEN RAISE EXCEPTION 'Active tenant required' USING ERRCODE = '23514'; END IF;
    INSERT INTO projection.tenant_heads (tenant_id) VALUES (selected_tenant) ON CONFLICT DO NOTHING;
    PERFORM 1 FROM projection.tenant_heads WHERE tenant_id = selected_tenant FOR UPDATE;
    DELETE FROM projection.current_properties WHERE tenant_id = selected_tenant;
    INSERT INTO projection.current_properties (
        tenant_id, message_id, protocol_package_id, protocol_package_version,
        output_index, binding_id, binding_revision, event_time_basis,
        asset_id, property_id, property_version, event_at_ms)
    SELECT DISTINCT ON (asset_id, property_id, property_version) *
    FROM projection.eligible_changes WHERE tenant_id = selected_tenant
    ORDER BY asset_id, property_id, property_version, event_at_ms DESC,
        message_id COLLATE "C" DESC, protocol_package_id COLLATE "C" DESC,
        protocol_package_version COLLATE "C" DESC, output_index DESC,
        binding_id COLLATE "C" DESC, binding_revision DESC, event_time_basis COLLATE "C" DESC;
    DELETE FROM projection.pending_changes WHERE tenant_id = selected_tenant;
    UPDATE projection.tenant_heads SET generation = generation + 1, revision = revision + 1,
        processed_count = (SELECT count(*) FROM history.asset_property_changes
            WHERE tenant_id = selected_tenant)
    WHERE tenant_id = selected_tenant;
END;
$$;
