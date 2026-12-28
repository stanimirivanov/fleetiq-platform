REVOKE EXECUTE ON ALL FUNCTIONS IN SCHEMA analytics, history, identity, ingestion,
    metadata, projection FROM PUBLIC;
CREATE ROLE fiq_test_history_writer NOLOGIN NOINHERIT;
GRANT USAGE ON SCHEMA projection, ingestion, history, metadata, analytics TO fiq_test_history_writer;
GRANT SELECT ON ingestion.accepted_messages, ingestion.decoded_observations,
    metadata.signal_binding_revisions, metadata.property_definitions TO fiq_test_history_writer;
GRANT SELECT (tenant_id, message_id, protocol_package_id, protocol_package_version,
    decoded_revision, canrover_message_id) ON ingestion.decoded_message_results TO fiq_test_history_writer;
GRANT INSERT, SELECT, UPDATE (runtime_lock_guard) ON history.asset_property_changes TO fiq_test_history_writer;
GRANT INSERT (tenant_id) ON projection.tenant_heads TO fiq_test_history_writer;
GRANT INSERT ON projection.pending_changes TO fiq_test_history_writer;
GRANT EXECUTE ON FUNCTION analytics.semantic_evidence_id(text,text,text,text,bigint,text,numeric,text)
    TO fiq_test_history_writer;

SET LOCAL ROLE fiq_test_history_writer;
DO $$
DECLARE
    source ingestion.decoded_observations;
    failed_constraint text;
BEGIN
    SELECT * INTO STRICT source FROM ingestion.decoded_observations
    WHERE tenant_id = 'tenant-a' AND output_index = 0;

    INSERT INTO history.asset_property_changes (
        tenant_id, message_id, protocol_package_id, protocol_package_version, output_index,
        binding_id, binding_revision, event_time_basis, event_at_ms,
        resolution_effective_at_ms, resolution_known_at_ms)
    VALUES (source.tenant_id, source.message_id, source.protocol_package_id,
        source.protocol_package_version, 0, 'first', 1, 'device_recorded',
        1798106400000, 1798106400000, 1798106400050);

    BEGIN
        INSERT INTO history.asset_property_changes (
            tenant_id, message_id, protocol_package_id, protocol_package_version, output_index,
            binding_id, binding_revision, event_time_basis, event_at_ms,
            resolution_effective_at_ms, resolution_known_at_ms)
        VALUES (source.tenant_id, source.message_id, source.protocol_package_id,
            source.protocol_package_version, 0, 'next', 1, 'device_recorded',
            1798106400000, 1798106400050, 1798106400050);
        RAISE EXCEPTION 'A device-timed frame was rebound at receipt';
    EXCEPTION WHEN check_violation THEN
        GET STACKED DIAGNOSTICS failed_constraint = CONSTRAINT_NAME;
        IF failed_constraint IS DISTINCT FROM 'ck_asset_property_change_lineage' THEN
            RAISE;
        END IF;
    END;
END;
$$;
RESET ROLE;
