REVOKE EXECUTE ON ALL FUNCTIONS IN SCHEMA analytics, history, identity, ingestion,
    metadata, projection FROM PUBLIC;
CREATE ROLE fiq_test_correction_writer NOLOGIN NOINHERIT;
CREATE ROLE fiq_test_projector NOLOGIN NOINHERIT;
GRANT USAGE ON SCHEMA projection, ingestion, history, metadata TO fiq_test_projector, fiq_test_correction_writer;
GRANT SELECT ON history.asset_property_changes, projection.current_properties
    TO fiq_test_projector, fiq_test_correction_writer;
GRANT SELECT (tenant_id, message_id, protocol_package_id, protocol_package_version,
    decoded_revision) ON ingestion.decoded_message_results TO fiq_test_projector, fiq_test_correction_writer;
GRANT SELECT (canrover_message_id, observation_count) ON ingestion.decoded_message_results
    TO fiq_test_correction_writer;
GRANT UPDATE (runtime_lock_guard) ON history.asset_property_changes
    TO fiq_test_projector, fiq_test_correction_writer;

GRANT SELECT ON metadata.tenants, metadata.signal_binding_revisions, projection.eligible_changes,
    projection.tenant_heads, projection.pending_changes TO fiq_test_projector;
GRANT UPDATE (runtime_lock_guard) ON metadata.tenants TO fiq_test_projector;
GRANT UPDATE (revision, processed_count, last_served_at) ON projection.tenant_heads TO fiq_test_projector;
GRANT INSERT, UPDATE, DELETE ON projection.current_properties TO fiq_test_projector;
GRANT DELETE ON projection.pending_changes TO fiq_test_projector;
GRANT EXECUTE ON FUNCTION projection.project_next() TO fiq_test_projector;

GRANT SELECT ON ingestion.accepted_messages, ingestion.canrover_normalisations,
    ingestion.canrover_corrections, ingestion.canrover_events, ingestion.canrover_latest_decoded,
    ingestion.canrover_acquisition_times TO fiq_test_correction_writer;
GRANT INSERT ON ingestion.canrover_corrections, ingestion.canrover_publications,
    ingestion.decoded_message_results, ingestion.decoded_observations,
    history.semantic_work, projection.pending_changes TO fiq_test_correction_writer;
GRANT EXECUTE ON FUNCTION ingestion.canrover_anchor_quality(ingestion.canrover_events, jsonb),
    ingestion.canrover_frame_span(jsonb), metadata.is_valid_identifier(text)
    TO fiq_test_correction_writer;
GRANT SELECT (tenant_id, message_id, protocol_package_id, protocol_package_version,
    output_index, binding_id, binding_revision, event_time_basis)
    ON projection.pending_changes TO fiq_test_correction_writer;
GRANT SELECT (tenant_id), INSERT (tenant_id), UPDATE (runtime_lock_guard)
    ON projection.tenant_heads TO fiq_test_correction_writer;

SET LOCAL ROLE fiq_test_projector;
DO $$
BEGIN
    IF (SELECT applied_count FROM projection.project_next()) IS DISTINCT FROM 1 THEN
        RAISE EXCEPTION 'Unexpected work count';
    END IF;
    IF (SELECT event_time_basis FROM projection.current_properties) IS DISTINCT FROM 'estimated' THEN
        RAISE EXCEPTION 'Missing initial projection';
    END IF;
END;
$$;
RESET ROLE;

SET LOCAL ROLE fiq_test_correction_writer;
INSERT INTO ingestion.canrover_corrections (tenant_id, message_id, rev, context, body)
SELECT tenant_id, message_id, 2,
    jsonb_set(context, '{resolution,basis,hi}', to_jsonb((body#>>'{tq,hi}')::bigint - 1)),
    jsonb_set(body || '{"rev":2}', '{tq,hi}', to_jsonb((body#>>'{tq,hi}')::bigint - 1))
FROM ingestion.canrover_latest_decoded;
RESET ROLE;

SET LOCAL ROLE fiq_test_projector;
DO $$
BEGIN
    IF (SELECT applied_count FROM projection.project_next()) IS DISTINCT FROM 1 THEN
        RAISE EXCEPTION 'Unexpected work count';
    END IF;
    IF EXISTS (SELECT 1 FROM projection.current_properties)
        OR (SELECT processed_count FROM projection.tenant_heads) IS DISTINCT FROM 1 THEN
        RAISE EXCEPTION 'Superseded projection survived correction';
    END IF;
END;
$$;
RESET ROLE;
