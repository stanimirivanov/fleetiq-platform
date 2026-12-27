-- Share the original CANRover record outcomes across ordinary and recovery
-- deliveries. Drain writers for exclusive locks, validation scans and the
-- generated column rewrite on the small pilot quarantine table. Existing
-- copies are ring E. Retain all rows and fence the route on rollback.

-- Keep every boot invariant from 0062. A recovered first publication retains
-- its actual topic and envelope and has no ordinary publication flags.
ALTER TABLE ingestion.canrover_events
    DROP CONSTRAINT ck_canrover_events_boot,
    ADD CONSTRAINT ck_canrover_events_boot CHECK (
        metadata.is_valid_identifier(authority)
        AND org COLLATE "C" ~ '^[a-z0-9-]{2,16}$'
        AND did COLLATE "C" ~ '^[A-Z0-9][A-Z0-9-]{2,31}$'
        AND ring = 'e' AND boot BETWEEN 1 AND 4294967295 AND ring_sequence BETWEEN 0 AND 4294967295
        AND (topic = 'fms/v1/' || org || '/dev/' || did || '/evt'
            OR (topic = 'fms/v1/' || org || '/dev/' || did || '/recover' AND NOT history))
        AND qos = 1 AND octet_length(stable_bytes) BETWEEN 1 AND 16384
        AND execution_policy = 1 AND octet_length(execution_sha256) = 32 AND outcome = 'accepted');

-- The first permanent failure still owns the single reverse reference.
-- A damaged wrapper with an unreadable ring cannot claim a terminal key.
ALTER TABLE ingestion.canrover_quarantine
    ADD COLUMN ring text DEFAULT 'e',
    ALTER COLUMN first_message_id SET EXPRESSION AS
        (CASE WHEN reason IN ('invalid_boot', 'stored', 'unreadable') THEN message_id END),
    DROP CONSTRAINT ck_canrover_quarantine_scope,
    DROP CONSTRAINT ck_canrover_quarantine_disposition,
    DROP CONSTRAINT ck_canrover_quarantine_id;

ALTER TABLE ingestion.canrover_quarantine
    -- Only pre-migration copies were guaranteed to be event publications.
    ALTER COLUMN ring DROP DEFAULT,
    ADD CONSTRAINT ck_canrover_quarantine_scope CHECK (
        metadata.is_valid_identifier(authority)
        AND org COLLATE "C" ~ '^[a-z0-9-]{2,16}$'
        AND did COLLATE "C" ~ '^[A-Z0-9][A-Z0-9-]{2,31}$'
        AND (ring IS NULL OR ring IN ('e', 't'))
        AND ((topic = 'fms/v1/' || org || '/dev/' || did || '/evt'
                AND ring IS NOT DISTINCT FROM 'e' AND reason NOT IN ('stored', 'unreadable'))
            OR topic = 'fms/v1/' || org || '/dev/' || did || '/recover')
        AND received_at_ms >= 0 AND octet_length(payload) <= 16384
        AND (stable_bytes IS NULL OR octet_length(stable_bytes) BETWEEN 1 AND octet_length(payload))
        AND (boot IS NULL OR boot BETWEEN 1 AND 4294967295)
        AND (ring_sequence IS NULL OR ring_sequence BETWEEN 0 AND 4294967295)),
    ADD CONSTRAINT ck_canrover_quarantine_disposition CHECK (
        (reason IN ('malformed', 'version', 'identity', 'publication') AND message_id IS NULL)
        OR (reason IN ('invalid_boot', 'stored', 'unreadable', 'repeat', 'conflict')
            AND message_id IS NOT NULL AND ring IS NOT NULL AND boot IS NOT NULL
            AND ring_sequence IS NOT NULL AND stable_bytes IS NOT NULL
            AND (reason <> 'invalid_boot' OR ring = 'e')
            AND (reason <> 'stored' OR (octet_length(stable_bytes) BETWEEN 2 AND 1024
                AND octet_length(payload) <= 1103))
            AND (topic NOT LIKE '%/recover' OR octet_length(payload) <= 1133))),
    -- Both rings use the 0062 original-key encoding. Topic is not identity.
    ADD CONSTRAINT ck_canrover_quarantine_id CHECK (
        message_id IS NULL OR message_id = 'canrover.v1.' || encode(sha256(
            convert_to('fleetiq/canrover/record/v1', 'UTF8') || decode('00', 'hex')
            || int4send(octet_length(convert_to(tenant_id, 'UTF8'))) || convert_to(tenant_id, 'UTF8')
            || int4send(octet_length(convert_to(device_asset_id, 'UTF8'))) || convert_to(device_asset_id, 'UTF8')
            || int4send(octet_length(org)) || convert_to(org, 'UTF8')
            || int4send(octet_length(did)) || convert_to(did, 'UTF8')
            || convert_to(ring, 'UTF8') || substring(int8send(boot) FROM 5)
            || substring(int8send(ring_sequence) FROM 5)), 'hex'));

COMMENT ON TABLE ingestion.canrover_quarantine IS 'Exact admitted QoS 1 event or recovery copies and immutable alert handoffs. Rejections never create application work.';
COMMENT ON COLUMN ingestion.canrover_quarantine.ring IS 'Event ring E or recovery envelope ring E/T. NULL only for an unverified recovery.';
COMMENT ON COLUMN ingestion.canrover_quarantine.stable_bytes IS 'Complete comparison input when available. For recovery these are the exact raw bytes, including any stored header.';
COMMENT ON COLUMN ingestion.canrover_events.stable_bytes IS 'Deterministic event without top-level tp or h, including a recovered boot raw map. Never compare just a digest.';
