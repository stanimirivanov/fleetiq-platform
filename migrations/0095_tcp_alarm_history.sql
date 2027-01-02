-- Read-only replay from accepted work. No writes, backfill or new locks on custody.
-- Disable readers before rollback. Retain all original work and STATUS history.
-- The host already checked each TLV. Skip extensions, even before the EVENT.
CREATE FUNCTION ingestion.tcp_event_value(body BYTEA) RETURNS BYTEA
LANGUAGE plpgsql IMMUTABLE STRICT PARALLEL SAFE AS $$
DECLARE
    pos INTEGER := 24;
    size INTEGER;
BEGIN
    WHILE pos + 3 <= octet_length(body) LOOP
        size := substring(body FROM pos + 2 FOR 2)::integer;
        IF pos + 3 + size > octet_length(body) THEN
            RETURN NULL;
        END IF;
        IF get_byte(body, pos) = 4 THEN
            RETURN substring(body FROM pos + 4 FOR size);
        END IF;
        pos := pos + 3 + size;
    END LOOP;
    RETURN NULL;
END;
$$;

CREATE VIEW ingestion.tcp_events AS
SELECT tenant_id, device_asset_id, copy_id, boot, sequence_number, period_boot,
    received_at_ms, ingestion.tcp_event_value(body) AS payload
FROM ingestion.tcp_record_copies
JOIN ingestion.tcp_pending_interpretations USING (tenant_id, device_asset_id, copy_id)
WHERE queue = 0 AND outcome = 'accepted';

CREATE VIEW ingestion.tcp_alarm_transitions AS
SELECT tenant_id, device_asset_id, copy_id, boot, sequence_number, period_boot, received_at_ms,
    get_byte(payload, 2) = 1 AS active,
    substring(payload FROM 4 FOR 2)::integer AS code,
    get_byte(payload, 5) AS severity, get_byte(payload, 6) AS bus, get_byte(payload, 7) AS slot,
    substring(payload FROM 9 FOR 4)::bigint AS activation_boot,
    substring(payload FROM 13 FOR 4)::bigint AS activation_sequence
FROM ingestion.tcp_events
WHERE octet_length(payload) = 16 AND substring(payload FROM 1 FOR 2) = decode('0105', 'hex');

-- Compare the original activation reference, never the clear's current period.
-- A later positive observation survives an earlier complete inventory.
CREATE VIEW ingestion.tcp_device_alarms AS
WITH inventory AS (
    SELECT tenant_id, device_asset_id, ARRAY[boot, connection, revision] AS position,
        facts -> 'inventory' AS items,
        (facts #>> '{events,period}')::bigint AS period,
        (facts #>> '{events,next}')::bigint AS boundary
    FROM ingestion.tcp_snapshots
    WHERE kind = 19 AND facts ? 'inventory'
), complete AS (
    SELECT DISTINCT ON (tenant_id, device_asset_id) tenant_id, device_asset_id,
        position, period, boundary
    FROM inventory
    WHERE items ->> 'complete' = 'true' AND period IS NOT NULL AND boundary IS NOT NULL
    ORDER BY tenant_id, device_asset_id, position DESC
), reports AS (
    SELECT tenant_id, device_asset_id, activation_boot, activation_sequence,
        code, severity, bus, slot, active, copy_id, NULL::bigint[] AS position
    FROM ingestion.tcp_alarm_transitions
    UNION ALL
    SELECT tenant_id, device_asset_id, a.boot, a.sequence, a.code, a.severity, a.bus, a.slot,
        true, NULL, position
    FROM inventory
    CROSS JOIN LATERAL jsonb_to_recordset(items -> 'active') AS a (
        boot BIGINT, sequence BIGINT, code INTEGER, severity INTEGER, bus INTEGER, slot INTEGER
    )
), descriptors AS (
    SELECT tenant_id, device_asset_id, activation_boot, activation_sequence,
        code, severity, bus, slot, bool_or(active) AS positive, bool_or(NOT active) AS cleared,
        max(copy_id) FILTER (WHERE active) AS activation_id,
        max(position) AS last_seen
    FROM reports
    GROUP BY tenant_id, device_asset_id, activation_boot, activation_sequence, code, severity, bus, slot
), ranked AS (
    SELECT *, count(*) OVER occurrence > 1 AS mismatch,
        row_number() OVER (occurrence ORDER BY activation_id IS NOT NULL DESC,
            last_seen DESC NULLS LAST, code, severity, bus, slot) AS preference
    FROM descriptors
    WINDOW occurrence AS (PARTITION BY tenant_id, device_asset_id, activation_boot, activation_sequence)
)
SELECT r.tenant_id, r.device_asset_id, activation_boot, activation_sequence,
    code, severity, bus, slot, activation_id, last_seen, c.position AS inventory_position,
    CASE
        WHEN e.copy_id IS NOT NULL AND activation_id IS NULL THEN 'conflict'
        WHEN NOT positive THEN 'unmatched'
        WHEN cleared THEN 'cleared'
        WHEN (last_seen IS NULL OR last_seen < c.position)
            AND (activation_boot < c.period OR
                (activation_boot <= c.position[1] AND activation_sequence < c.boundary))
            THEN 'absent'
        ELSE 'active'
    END AS state,
    mismatch OR (e.copy_id IS NOT NULL AND activation_id IS NULL) AS pairing_conflict
FROM ranked AS r
LEFT JOIN complete AS c USING (tenant_id, device_asset_id)
LEFT JOIN ingestion.tcp_events AS e
    ON e.tenant_id = r.tenant_id AND e.device_asset_id = r.device_asset_id
    AND e.boot = activation_boot AND e.sequence_number = activation_sequence
WHERE preference = 1;

COMMENT ON VIEW ingestion.tcp_device_alarms IS 'Last supported device state per activation. Absence is an inventory observation only. No equipment alarms or notification effects.';
COMMENT ON VIEW ingestion.tcp_alarm_transitions IS 'Original reports, including unmatched, redundant and conflicting clears. Join record time by tenant, device and copy.';
