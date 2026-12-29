-- Only for a fresh single-tenant lab cluster. The live process never
-- inherits the provisioning login, DDL, route activation or correction.
BEGIN;
CREATE ROLE :"role" LOGIN PASSWORD :'secret';
GRANT USAGE ON SCHEMA public, metadata, ingestion, history TO :"role";
GRANT SELECT ON public._sqlx_migrations, metadata.tenants,
    metadata.asset_external_identifiers, metadata.communication_devices, metadata.assets,
    metadata.protocol_package_releases, ingestion.protocol_admissions, ingestion.protocol_artifacts,
    ingestion.protocol_route_heads, ingestion.protocol_route_revisions,
    ingestion.canrover_boot_clocks, ingestion.canrover_ring_resets, ingestion.canrover_loss_events,
    ingestion.canrover_publication_messages, ingestion.canrover_corrections, ingestion.decoded_message_results TO :"role";
GRANT UPDATE (runtime_lock_guard) ON metadata.tenants, metadata.asset_external_identifiers,
    ingestion.protocol_route_heads TO :"role";
GRANT SELECT, INSERT, UPDATE ON ingestion.mqtt_subscriber_evidence TO :"role";
GRANT SELECT, INSERT ON ingestion.accepted_messages, ingestion.canrover_events,
    ingestion.canrover_outcomes, ingestion.canrover_application_work, ingestion.canrover_quarantine,
    ingestion.canrover_operator_alerts, ingestion.canrover_receipt_timings,
    ingestion.canrover_snapshots, ingestion.canrover_sequence_checks, ingestion.canrover_normalisations,
    ingestion.canrover_outbox, ingestion.canrover_publications TO :"role";
GRANT UPDATE (ordinal) ON ingestion.canrover_publications TO :"role";
GRANT INSERT (tenant_id, message_id) ON ingestion.canrover_application_progress TO :"role";
GRANT INSERT ON ingestion.decoded_message_results, ingestion.decoded_observations, history.semantic_work TO :"role";
GRANT EXECUTE ON FUNCTION ingestion.canrover_batch_time, ingestion.canrover_anchor_quality TO :"role";
COMMIT;
