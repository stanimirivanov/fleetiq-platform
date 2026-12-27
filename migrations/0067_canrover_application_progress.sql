-- FleetIQ's single application consumer. Keep the immutable tenant-owned
-- handoff as the permanent receipt witness. Track its lease and result
-- separately. Drain writers for the trigger, backfill and reverse FK scan.
-- Retain all three on rollback. No rewrite of original input or work.

-- A bounded delivery can use just this view without granting the worker
-- direct access to private raw, quarantine, credential or routing tables.
CREATE VIEW ingestion.canrover_application_inputs AS
SELECT w.tenant_id, w.message_id, e.device_asset_id, e.org, e.did,
    e.ring, e.boot, e.ring_sequence, e.topic, e.history, e.stable_bytes,
    m.received_at_ms
FROM ingestion.canrover_application_work w
    JOIN ingestion.canrover_events e USING (tenant_id, message_id)
    JOIN ingestion.accepted_messages m USING (tenant_id, message_id, device_asset_id);
COMMENT ON VIEW ingestion.canrover_application_inputs IS 'Platform handoff of accepted records. Stable CBOR preserves acquisition time and all details. The first publication remains in the raw log.';
COMMENT ON TABLE ingestion.canrover_application_work IS 'Immutable handoff created pending. Consult application progress for the remaining debt.';

-- The deadline is also the next time a worker may reclaim this item.
-- NULL permanently retires the lease and requires the exact result below.
CREATE TABLE ingestion.canrover_application_progress (
    tenant_id text NOT NULL,
    message_id text NOT NULL,
    generation bigint NOT NULL DEFAULT 0,
    available_at timestamptz DEFAULT statement_timestamp(),
    completed_id text GENERATED ALWAYS AS
        (CASE WHEN available_at IS NULL THEN message_id END) STORED,
    CONSTRAINT pk_canrover_application_progress PRIMARY KEY (tenant_id, message_id),
    CONSTRAINT fk_canrover_application_progress_work FOREIGN KEY (tenant_id, message_id)
        REFERENCES ingestion.canrover_application_work (tenant_id, message_id) ON DELETE RESTRICT,
    CONSTRAINT uq_canrover_application_completion UNIQUE (tenant_id, completed_id, generation),
    CONSTRAINT ck_canrover_application_generation CHECK (
        generation >= 0 AND (available_at IS NULL OR isfinite(available_at))
        AND (available_at IS NOT NULL OR generation > 0))
);
COMMENT ON TABLE ingestion.canrover_application_progress IS 'One independent FleetIQ application lease per accepted record. Generation zero has never been claimed.';
COMMENT ON COLUMN ingestion.canrover_application_progress.available_at IS 'Database clock eligibility, then lease expiry. NULL only after atomic completion.';

-- Never scan completed history to find one ready record.
CREATE INDEX ix_canrover_application_ready ON ingestion.canrover_application_progress
    (tenant_id, available_at, message_id) WHERE available_at IS NOT NULL;

-- Provision progress even for a writer inserting only the original handoff.
CREATE FUNCTION ingestion.start_canrover_application_work() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO ingestion.canrover_application_progress (tenant_id, message_id)
    VALUES (NEW.tenant_id, NEW.message_id);
    RETURN NEW;
END;
$$;
COMMENT ON FUNCTION ingestion.start_canrover_application_work() IS 'Enqueue the original delivery in the same acceptance transaction.';
-- The reverse FK also prevents silent suppression of this insertion.
CREATE TRIGGER canrover_application_start AFTER INSERT ON ingestion.canrover_application_work
    FOR EACH ROW EXECUTE FUNCTION ingestion.start_canrover_application_work();

INSERT INTO ingestion.canrover_application_progress (tenant_id, message_id)
SELECT tenant_id, message_id FROM ingestion.canrover_application_work;

ALTER TABLE ingestion.canrover_application_work ADD CONSTRAINT fk_canrover_application_work_progress
    FOREIGN KEY (tenant_id, message_id)
    REFERENCES ingestion.canrover_application_progress (tenant_id, message_id)
    ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED;

-- Sample actual database time even when a transaction spans a deadline.
CREATE FUNCTION ingestion.canrover_lease_time() RETURNS timestamptz LANGUAGE sql VOLATILE
    RETURN pg_catalog.clock_timestamp();
COMMENT ON FUNCTION ingestion.canrover_lease_time() IS 'Current database instant shared by CANRover lease checks and the transition guard.';

-- Enforce monotonic ownership even on direct writes. Only the current,
-- unexpired generation may complete. Completion cannot be reset.
CREATE FUNCTION ingestion.guard_canrover_progress() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.tenant_id <> OLD.tenant_id OR NEW.message_id <> OLD.message_id
        OR OLD.available_at IS NULL
        OR (NEW.available_at IS NOT NULL AND
            (OLD.available_at > ingestion.canrover_lease_time() OR NEW.generation <> OLD.generation + 1))
        OR (NEW.available_at IS NULL AND
            (OLD.available_at <= ingestion.canrover_lease_time() OR NEW.generation <> OLD.generation)) THEN
        RAISE EXCEPTION 'Invalid CANRover application lease transition' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
COMMENT ON FUNCTION ingestion.guard_canrover_progress() IS 'Require a fresh generation on reclaim and a live generation for completion.';
-- Lease transitions serialize on the one work row.
CREATE TRIGGER canrover_progress_guard BEFORE UPDATE ON ingestion.canrover_application_progress
    FOR EACH ROW EXECUTE FUNCTION ingestion.guard_canrover_progress();

-- Project only what the application consumes now. The tenant-scoped key
-- resolves exact device identity, publication, details and receipt time.
-- Unavailable counters stay NULL. CBOR unsigned counters can use all 64 bits.
CREATE TABLE ingestion.canrover_application_results (
    tenant_id text NOT NULL,
    message_id text NOT NULL,
    generation bigint NOT NULL,
    clock_source text NOT NULL,
    source_ms bigint NOT NULL,
    clock_age_seconds bigint,
    event_key text,
    source_slot text,
    severity smallint,
    uptime_seconds bigint,
    dropped numeric(20, 0),
    quarantined numeric(20, 0),
    CONSTRAINT pk_canrover_application_results PRIMARY KEY (tenant_id, message_id),
    CONSTRAINT fk_canrover_application_results_progress FOREIGN KEY (tenant_id, message_id, generation)
        REFERENCES ingestion.canrover_application_progress (tenant_id, completed_id, generation)
        ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED,
    CONSTRAINT ck_canrover_application_clock CHECK (
        (clock_source = 'none' AND source_ms BETWEEN 0 AND 4294967295 AND clock_age_seconds IS NULL)
        OR (clock_source IN ('gnss', 'ntp') AND source_ms BETWEEN 1577836800000 AND 4102444800000
            AND clock_age_seconds IS NOT NULL AND clock_age_seconds BETWEEN 0 AND 4294967295)),
    CONSTRAINT ck_canrover_application_result CHECK (
        (event_key IS NOT NULL AND octet_length(event_key) <= 64
            AND event_key COLLATE "C" ~ '^[a-z][a-z0-9_]*([.][a-z0-9_]+)*$'
            AND source_slot IS NOT NULL AND source_slot COLLATE "C" ~ '^(dev|a[1-9])$'
            AND severity IS NOT NULL AND severity BETWEEN 0 AND 4
            AND uptime_seconds IS NULL AND dropped IS NULL AND quarantined IS NULL)
        OR (event_key IS NULL AND source_slot IS NULL AND severity IS NULL
            AND uptime_seconds IS NOT NULL AND uptime_seconds BETWEEN 0 AND 4294967295
            AND (dropped IS NULL OR dropped BETWEEN 0 AND 18446744073709551615)
            AND (quarantined IS NULL OR quarantined BETWEEN 0 AND 18446744073709551615)))
);
COMMENT ON TABLE ingestion.canrover_application_results IS 'One immutable application projection per original device record. Join inputs by tenant and message for full source evidence.';
COMMENT ON COLUMN ingestion.canrover_application_results.source_ms IS 'Milliseconds since creating boot when clock_source is none, otherwise original UTC Unix milliseconds.';
COMMENT ON COLUMN ingestion.canrover_application_results.quarantined IS 'Reported cumulative quarantines since boot. Independent of dropped records.';
-- A completed progress row must always have its own result, and vice versa.
ALTER TABLE ingestion.canrover_application_progress ADD CONSTRAINT fk_canrover_application_progress_result
    FOREIGN KEY (tenant_id, completed_id)
    REFERENCES ingestion.canrover_application_results (tenant_id, message_id)
    ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED;
-- Retain applied business effects on every retry.
CREATE TRIGGER canrover_application_results_immutable BEFORE UPDATE OR DELETE ON ingestion.canrover_application_results
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
