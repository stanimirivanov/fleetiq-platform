-- Only for a fresh single-tenant lab cluster. The live process never
-- inherits the provisioning login, DDL, route activation or correction.
BEGIN;
CREATE ROLE :"role" LOGIN PASSWORD :'secret';
GRANT USAGE ON SCHEMA public, metadata, ingestion, history TO :"role";
GRANT SELECT ON public._sqlx_migrations, metadata.tenants,
    metadata.asset_external_identifiers, metadata.communication_devices, metadata.assets,
    metadata.protocol_package_releases, ingestion.protocol_admissions, ingestion.protocol_artifacts,
    ingestion.protocol_route_heads, ingestion.protocol_route_revisions,
    ingestion.canrover_acquisition_times, ingestion.canrover_boot_clocks, ingestion.canrover_ring_resets, ingestion.canrover_loss_events,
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
-- Only in this disposable database. Each subscriber transaction processes
-- one delivery. BEFORE INSERT also sees ON CONFLICT DO NOTHING. A different
-- stable copy may claim the same ID but adds a conflict in that transaction.
-- Both markers roll back with any failed commit. No payloads are copied.
CREATE SCHEMA joint;
CREATE TABLE joint.attempts (
    tenant_id text NOT NULL,
    message_id text NOT NULL,
    transaction_id xid8 NOT NULL DEFAULT pg_current_xact_id(),
    ordinal bigint GENERATED ALWAYS AS IDENTITY,
    conflict boolean NOT NULL,
    PRIMARY KEY (tenant_id, transaction_id, message_id, conflict)
);
CREATE FUNCTION joint.record_attempt() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO joint.attempts (tenant_id, message_id, conflict)
    VALUES (NEW.tenant_id, NEW.message_id, TG_ARGV[0] = 'conflict');
    RETURN NEW;
END;
$$;
CREATE TRIGGER joint_claim BEFORE INSERT ON ingestion.canrover_outcomes
    FOR EACH ROW WHEN (NEW.outcome = 'accepted') EXECUTE FUNCTION joint.record_attempt('claim');
CREATE TRIGGER joint_conflict AFTER INSERT ON ingestion.canrover_quarantine
    FOR EACH ROW WHEN (NEW.reason = 'conflict') EXECUTE FUNCTION joint.record_attempt('conflict');
GRANT USAGE ON SCHEMA joint TO :"role";
GRANT SELECT, INSERT (tenant_id, message_id, conflict) ON joint.attempts TO :"role";
COMMIT;
