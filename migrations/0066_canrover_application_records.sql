-- Accept device events on E and diagnostics on T with the same immutable
-- tenant-owned evidence and pending handoff. Drain pilot writers for exclusive
-- validation scans and the generated quarantine key rewrite. No new identities
-- or backfill. Retain all rows and fence the assignment on rollback.

-- Derive the ring from the ordinary topic. Recovery uses its verified inner
-- record, never the outer topic or an inferred history flag.
ALTER TABLE ingestion.canrover_events
    DROP CONSTRAINT ck_canrover_events_boot,
    ADD CONSTRAINT ck_canrover_events_boot CHECK (
        metadata.is_valid_identifier(authority)
        AND org COLLATE "C" ~ '^[a-z0-9-]{2,16}$'
        AND did COLLATE "C" ~ '^[A-Z0-9][A-Z0-9-]{2,31}$'
        AND ring IN ('e', 't') AND boot BETWEEN 1 AND 4294967295 AND ring_sequence BETWEEN 0 AND 4294967295
        AND ((ring = 'e' AND topic = 'fms/v1/' || org || '/dev/' || did || '/evt')
            OR (ring = 't' AND topic = 'fms/v1/' || org || '/dev/' || did || '/diag')
            OR (topic = 'fms/v1/' || org || '/dev/' || did || '/recover' AND NOT history))
        AND qos = 1 AND octet_length(stable_bytes) BETWEEN 1 AND 16384
        AND execution_policy = 1 AND octet_length(execution_sha256) = 32 AND outcome = 'accepted');

COMMENT ON TABLE ingestion.canrover_events IS 'Immutable accepted events and diagnostics, including recovered originals. The raw log retains first arrival and publication.';
COMMENT ON COLUMN ingestion.canrover_events.stable_bytes IS 'Complete deterministic device record without top-level tp or h. Includes the original time evidence.';

-- Only a permanent stable failure can claim a new quarantined key here.
-- Keep unverified, retained, stored, repeated and conflicting copies distinct.
ALTER TABLE ingestion.canrover_quarantine
    ALTER COLUMN first_message_id SET EXPRESSION AS
        (CASE WHEN reason IN ('invalid_boot', 'invalid_application', 'stored', 'unreadable') THEN message_id END),
    DROP CONSTRAINT ck_canrover_quarantine_scope,
    DROP CONSTRAINT ck_canrover_quarantine_disposition,
    ADD CONSTRAINT ck_canrover_quarantine_scope CHECK (
        metadata.is_valid_identifier(authority)
        AND org COLLATE "C" ~ '^[a-z0-9-]{2,16}$'
        AND did COLLATE "C" ~ '^[A-Z0-9][A-Z0-9-]{2,31}$'
        AND (ring IS NULL OR ring IN ('e', 't'))
        AND ((topic = 'fms/v1/' || org || '/dev/' || did || '/evt'
                AND ring IS NOT DISTINCT FROM 'e' AND reason NOT IN ('stored', 'unreadable'))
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
        AND (ring_sequence IS NULL OR ring_sequence BETWEEN 0 AND 4294967295)),
    ADD CONSTRAINT ck_canrover_quarantine_disposition CHECK (
        (reason IN ('malformed', 'version', 'identity', 'publication') AND message_id IS NULL)
        OR (reason IN ('invalid_boot', 'invalid_application', 'stored', 'unreadable', 'repeat', 'conflict')
            AND message_id IS NOT NULL AND ring IS NOT NULL AND boot IS NOT NULL
            AND ring_sequence IS NOT NULL AND stable_bytes IS NOT NULL
            AND (reason <> 'invalid_boot' OR ring = 'e')
            AND (reason <> 'stored' OR (octet_length(stable_bytes) BETWEEN 2 AND 1024
                AND octet_length(payload) <= 1103))
            AND (topic NOT LIKE '%/recover' OR octet_length(payload) <= 1133)));
