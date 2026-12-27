-- Device alarms share E custody, immutable evidence and application work
-- with events. Drain writers for exclusive constraint validation scans.
-- No rewrite or backfill. Retain the tenant-owned ledger on rollback.

-- Derive the ring from the ordinary topic. Recovery uses its verified inner
-- record, never the outer topic or an inferred history flag.
ALTER TABLE ingestion.canrover_events
    ADD COLUMN device_alarm boolean NOT NULL DEFAULT FALSE,
    ADD CONSTRAINT ck_canrover_alarm_origin CHECK (
        (device_alarm AND ring = 'e' AND (topic LIKE '%/alm' OR topic LIKE '%/recover'))
        OR (NOT device_alarm AND topic NOT LIKE '%/alm')),
    DROP CONSTRAINT ck_canrover_events_boot,
    ADD CONSTRAINT ck_canrover_events_boot CHECK (
        metadata.is_valid_identifier(authority)
        AND org COLLATE "C" ~ '^[a-z0-9-]{2,16}$'
        AND did COLLATE "C" ~ '^[A-Z0-9][A-Z0-9-]{2,31}$'
        AND ring IN ('e', 't') AND boot BETWEEN 1 AND 4294967295 AND ring_sequence BETWEEN 0 AND 4294967295
        AND ((ring = 'e' AND topic IN ('fms/v1/' || org || '/dev/' || did || '/evt',
                'fms/v1/' || org || '/dev/' || did || '/alm'))
            OR (ring = 't' AND topic = 'fms/v1/' || org || '/dev/' || did || '/diag')
            OR (topic = 'fms/v1/' || org || '/dev/' || did || '/recover' AND NOT history))
        AND qos = 1 AND octet_length(stable_bytes) BETWEEN 1 AND 16384
        AND execution_policy = 1 AND octet_length(execution_sha256) = 32 AND outcome = 'accepted');

COMMENT ON TABLE ingestion.canrover_events IS 'Immutable accepted events, device alarms and diagnostics, including recovered originals. The raw log retains first arrival and publication.';

COMMENT ON COLUMN ingestion.canrover_events.device_alarm IS 'Host-verified original kind. Older assignments could only accept events and diagnostics.';

-- Append the verified discriminator so the restricted worker can check
-- both directions without reading private tables or parsing CBOR in SQL.
CREATE OR REPLACE VIEW ingestion.canrover_application_inputs AS
SELECT w.tenant_id, w.message_id, e.device_asset_id, e.org, e.did,
    e.ring, e.boot, e.ring_sequence, e.topic, e.history, e.stable_bytes,
    m.received_at_ms, e.device_alarm
FROM ingestion.canrover_application_work w
    JOIN ingestion.canrover_events e USING (tenant_id, message_id)
    JOIN ingestion.accepted_messages m USING (tenant_id, message_id, device_asset_id);

-- Keep malformed or conflicting device alarm copies under the same guard.
ALTER TABLE ingestion.canrover_quarantine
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
            OR (topic = 'fms/v1/' || org || '/dev/' || did || '/diag'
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

-- Keep compatible device keys generic. A bus is optional only outside
-- can.*. Device inputs cannot claim the normaliser's data.* namespace.
CREATE FUNCTION ingestion.valid_canrover_alarm(alarm_key text, bus smallint)
    RETURNS boolean LANGUAGE sql IMMUTABLE
    RETURN alarm_key IS NOT NULL AND octet_length(alarm_key) <= 64
        AND alarm_key COLLATE "C" ~ '^[a-z][a-z0-9_]*([.][a-z0-9_]+)*$'
        AND alarm_key NOT LIKE 'data.%'
        AND alarm_key NOT IN ('device.boot', 'device.shutdown', 'can.id_lost', 'queue.dropped', 'queue.reset',
            'queue.error', 'clock.step', 'clock.anchor', 'modem.recovery', 'fota.state', 'cfg.changed', 'cfg.reverted',
            'sec.auth_fail', 'sec.cmd_reject', 'sec.tls_fail', 'clock.unsynced', 'queue.full', 'queue.stuck',
            'device.error', 'fota.running', 'service.unlocked', 'power.loss')
        AND (bus IS NOT NULL OR alarm_key NOT LIKE 'can.%')
        AND (bus IS NULL OR bus BETWEEN 0 AND 15);
COMMENT ON FUNCTION ingestion.valid_canrover_alarm(text, smallint) IS 'Structural device key and optional bus checks shared by reports and transitions.';

-- Results remain immutable and subject to the reciprocal progress references.
-- An alarm is neither an event nor a diagnostic. Only the device registry
-- can populate this projection. Leave normaliser alarms entirely separate.
ALTER TABLE ingestion.canrover_application_results
    ADD COLUMN alarm_key text,
    ADD COLUMN alarm_id bigint,
    ADD COLUMN alarm_bus smallint,
    DROP CONSTRAINT ck_canrover_application_result,
    ADD CONSTRAINT ck_canrover_application_result CHECK (
        (alarm_id IS NULL AND alarm_key IS NULL AND alarm_bus IS NULL AND (
            (event_key IS NOT NULL AND octet_length(event_key) <= 64
                AND event_key COLLATE "C" ~ '^[a-z][a-z0-9_]*([.][a-z0-9_]+)*$'
                AND source_slot IS NOT NULL AND source_slot COLLATE "C" ~ '^(dev|a[1-9])$'
                AND severity IS NOT NULL AND severity BETWEEN 0 AND 4
                AND uptime_seconds IS NULL AND dropped IS NULL AND quarantined IS NULL)
            OR (event_key IS NULL AND source_slot IS NULL AND severity IS NULL
                AND uptime_seconds IS NOT NULL AND uptime_seconds BETWEEN 0 AND 4294967295
                AND (dropped IS NULL OR dropped BETWEEN 0 AND 18446744073709551615)
                AND (quarantined IS NULL OR quarantined BETWEEN 0 AND 18446744073709551615))))
        OR (alarm_id IS NOT NULL AND alarm_id BETWEEN 0 AND 4294967295
            AND ingestion.valid_canrover_alarm(alarm_key, alarm_bus)
            AND severity IS NOT NULL AND severity BETWEEN 0 AND 4
            AND CASE
                WHEN alarm_key IN ('can.bus_off', 'can.open_failed') THEN severity = 3
                WHEN alarm_key IN ('can.error_passive', 'can.no_frames') THEN severity = 2
                ELSE TRUE
            END
            AND event_key IS NULL AND source_slot IS NOT DISTINCT FROM 'dev'
            AND uptime_seconds IS NULL AND dropped IS NULL AND quarantined IS NULL));
COMMENT ON COLUMN ingestion.canrover_application_results.alarm_id IS 'Sequence of the activation in this device boot. Independent of equipment alarm numbers.';

-- The input is immutable. Check its coordinates using the same view that
-- grants the application worker access to a claimed publication.
CREATE FUNCTION ingestion.guard_canrover_alarm_result() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM ingestion.canrover_application_inputs i
        WHERE i.tenant_id = NEW.tenant_id AND i.message_id = NEW.message_id
            AND i.device_alarm = (NEW.alarm_id IS NOT NULL)
            AND (NOT i.device_alarm OR i.ring_sequence >= NEW.alarm_id)
    ) THEN
        RAISE EXCEPTION 'invalid device alarm input' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
COMMENT ON FUNCTION ingestion.guard_canrover_alarm_result() IS 'Require an E alarm or recovery with an activation at or before this transition.';
CREATE TRIGGER canrover_alarm_result_guard BEFORE INSERT ON ingestion.canrover_application_results
    FOR EACH ROW EXECUTE FUNCTION ingestion.guard_canrover_alarm_result();

-- Keep the first delivery provenance, even when a newer status has already
-- reconciled the condition. Only the activation itself has sq = aid.
CREATE VIEW ingestion.canrover_device_alarm_history AS
SELECT i.tenant_id, i.device_asset_id, i.org, i.did, i.boot, i.ring_sequence,
    r.alarm_id, r.alarm_key, r.alarm_bus AS bus, r.severity, i.ring_sequence = r.alarm_id AS active,
    r.clock_source, r.source_ms, r.clock_age_seconds, i.received_at_ms, i.history, i.message_id
FROM ingestion.canrover_application_inputs i
    JOIN ingestion.canrover_application_results r USING (tenant_id, message_id)
WHERE i.ring = 'e' AND r.alarm_id IS NOT NULL;
COMMENT ON VIEW ingestion.canrover_device_alarm_history IS 'One applied transition per accepted device alarm. Order by boot and E sequence within a device, independent of delivery or completion order.';

-- PostgreSQL CHECK expressions cannot directly unnest the paired arrays.
CREATE FUNCTION ingestion.valid_canrover_alarm_list(ids bigint[], keys text[], buses smallint[])
    RETURNS boolean LANGUAGE sql IMMUTABLE
    AS $$
        SELECT cardinality(ids) = (SELECT count(DISTINCT id) FROM unnest(ids) AS numbers(id))
            AND NOT EXISTS (
                SELECT 1 FROM unnest(keys, buses) AS a(k, bus)
                WHERE NOT ingestion.valid_canrover_alarm(a.k, a.bus)
            );
    $$;
COMMENT ON FUNCTION ingestion.valid_canrover_alarm_list(bigint[], text[], smallint[]) IS 'Validate each reported condition with its original bus, preserving absence.';

-- Non-Will status is a complete replacement set, including the empty set.
-- Store the bounded list atomically with the report. Earlier assignments,
-- metadata and Wills carry no alarm authority. Start a fresh assignment.
ALTER TABLE ingestion.canrover_snapshots
    ADD COLUMN alarm_boot bigint,
    ADD COLUMN event_next bigint,
    ADD COLUMN alarm_ids bigint[],
    ADD COLUMN alarm_keys text[],
    ADD COLUMN alarm_buses smallint[],
    ADD CONSTRAINT ck_canrover_snapshot_alarms CHECK (
        (alarm_boot IS NULL AND event_next IS NULL AND alarm_ids IS NULL
            AND alarm_keys IS NULL AND alarm_buses IS NULL)
        OR (heartbeat_seconds IS NOT NULL AND alarm_boot IS NOT NULL
            AND alarm_boot BETWEEN 1 AND 4294967295 AND event_next IS NOT NULL
            AND event_next BETWEEN 0 AND 4294967295
            AND alarm_ids IS NOT NULL AND alarm_keys IS NOT NULL AND alarm_buses IS NOT NULL
            AND cardinality(alarm_ids) = cardinality(alarm_keys)
            AND cardinality(alarm_ids) = cardinality(alarm_buses)
            AND array_position(alarm_ids, NULL) IS NULL
            AND 0 <= ALL (alarm_ids) AND event_next > ALL (alarm_ids)
            AND ingestion.valid_canrover_alarm_list(alarm_ids, alarm_keys, alarm_buses)));
COMMENT ON COLUMN ingestion.canrover_snapshots.event_next IS 'First E sequence outside this status. NULL means no alarm resynchronization.';
COMMENT ON COLUMN ingestion.canrover_snapshots.alarm_ids IS 'Active device aids paired positionally with alarm_keys and alarm_buses. Empty explicitly reconciles all prior alarms.';

-- Use the highest E frontier within the newest boot. A fresh connection
-- cannot rewind E. A reset on a higher boot can restart sequence numbering.
CREATE INDEX ix_canrover_alarm_frontier ON ingestion.canrover_snapshots
    (tenant_id, device_asset_id, org, did, alarm_boot DESC, event_next DESC, evidence_id DESC)
    WHERE alarm_boot IS NOT NULL;

-- Resolve the entire projection in one database snapshot. Status replaces
-- everything before its frontier. Only later transitions compete with its
-- listed activations. A late activation can never outrank its own clear.
CREATE VIEW ingestion.canrover_current_device_alarms AS
WITH frontier AS (
    SELECT DISTINCT ON (tenant_id, device_asset_id, org, did)
        tenant_id, device_asset_id, org, did, alarm_boot AS boot, event_next,
        alarm_ids, alarm_keys, alarm_buses
    FROM ingestion.canrover_snapshots
    WHERE alarm_boot IS NOT NULL
    ORDER BY tenant_id, device_asset_id, org, did, alarm_boot DESC, event_next DESC, evidence_id DESC
), evidence AS (
    SELECT f.tenant_id, f.device_asset_id, f.org, f.did, f.boot,
        a.alarm_id, a.alarm_key, a.bus, a.alarm_id AS ring_sequence, TRUE AS active
    FROM frontier f
        CROSS JOIN LATERAL unnest(f.alarm_ids, f.alarm_keys, f.alarm_buses) AS a(alarm_id, alarm_key, bus)
    UNION ALL
    SELECT h.tenant_id, h.device_asset_id, h.org, h.did, h.boot,
        h.alarm_id, h.alarm_key, h.bus, h.ring_sequence, h.active
    FROM ingestion.canrover_device_alarm_history h
        LEFT JOIN frontier f USING (tenant_id, device_asset_id, org, did)
    WHERE f.boot IS NULL OR (h.boot, h.ring_sequence) >= (f.boot, f.event_next)
), latest AS (
    SELECT DISTINCT ON (tenant_id, device_asset_id, org, did, boot, alarm_id, alarm_key, bus) *
    FROM evidence
    ORDER BY tenant_id, device_asset_id, org, did, boot, alarm_id, alarm_key, bus, ring_sequence DESC
)
SELECT tenant_id, device_asset_id, org, did, boot, alarm_id, alarm_key, bus
FROM latest
WHERE active;
COMMENT ON VIEW ingestion.canrover_current_device_alarms IS 'Active device alarms from applied results and authoritative non-Will status. Independent of delivery order, contact expiry and equipment alarms.';
