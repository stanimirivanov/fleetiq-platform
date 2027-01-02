-- Historical queries only. No rewrite, backfill, publication or change to live clocks.
-- Stop readers before rollback and keep the original records and arrival times.
CREATE FUNCTION ingestion.tcp_u64(value BYTEA) RETURNS NUMERIC
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
RETURN CASE WHEN octet_length(value) = 8 THEN
    substring(value FROM 1 FOR 4)::bigint::numeric * 4294967296
    + substring(value FROM 5 FOR 4)::bigint END;

CREATE VIEW ingestion.tcp_record_clocks AS
SELECT tenant_id, device_asset_id, copy_id, queue, boot, sequence_number, received_at_ms,
    get_byte(body, 2) AS clock,
    ingestion.tcp_u64(substring(body FROM 13 FOR 8)) AS base_ms,
    nullif(substring(body FROM 21 FOR 4)::bigint, 4294967295) AS age_s
FROM ingestion.tcp_record_copies
JOIN ingestion.tcp_pending_interpretations USING (tenant_id, device_asset_id, copy_id)
WHERE outcome = 'accepted';

CREATE VIEW ingestion.tcp_clock_witnesses AS
SELECT tenant_id, device_asset_id, copy_id, c.boot, c.clock, c.age_s, c.received_at_ms,
    c.base_ms AS utc_ms, ingestion.tcp_u64(substring(e.payload FROM 3 FOR 8)) AS uptime_ms
FROM ingestion.tcp_events AS e
JOIN ingestion.tcp_record_clocks AS c USING (tenant_id, device_asset_id, copy_id)
WHERE c.clock IN (1, 2) AND octet_length(e.payload) = 10
    AND substring(e.payload FROM 1 FOR 2) = decode('0101', 'hex');

CREATE VIEW ingestion.tcp_record_times AS
WITH offsets AS (
    SELECT tenant_id, device_asset_id, boot, min(utc_ms - uptime_ms) AS low_ms,
        max(utc_ms - uptime_ms) AS high_ms
    FROM ingestion.tcp_clock_witnesses
    GROUP BY tenant_id, device_asset_id, boot
)
SELECT c.*, coalesce(low_ms <> high_ms, false) AS conflicting_anchors,
    CASE WHEN clock IN (1, 2) THEN base_ms
         WHEN clock = 0 AND low_ms = high_ms
            AND base_ms + low_ms BETWEEN 0 AND 18446744073709551615
         THEN base_ms + low_ms END AS utc_ms
FROM ingestion.tcp_record_clocks AS c
LEFT JOIN offsets USING (tenant_id, device_asset_id, boot);

COMMENT ON VIEW ingestion.tcp_clock_witnesses IS 'All valid same-instant UTC and uptime pairs. Clock age is in seconds and NULL means unknown.';
COMMENT ON VIEW ingestion.tcp_record_times IS 'Historical record base time only. Conflicting offsets or overflow leave uptime unresolved. Never advance freshness or deliver effects from this view.';
