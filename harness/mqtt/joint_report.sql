-- A single snapshot of this run's dedicated database. Ranges cover accepted
-- first copies. Unknown leading, trailing and cross-boot gaps require board data.
WITH events AS (
    SELECT ring, boot, ring_sequence, history, qos,
        ring_sequence - row_number() OVER (PARTITION BY ring, boot ORDER BY ring_sequence) AS span
    FROM ingestion.canrover_events
    WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01'
), ranges AS (
    SELECT ring, boot, min(ring_sequence) AS first, max(ring_sequence) AS last,
        count(*) AS records, count(*) FILTER (WHERE history) AS history_first,
        count(*) FILTER (WHERE qos = 0) AS qos_zero_first
    FROM events
    GROUP BY ring, boot, span
), accepted AS (
    SELECT *, first - lag(last) OVER (PARTITION BY ring, boot ORDER BY first) - 1 AS internal_gap_before
    FROM ranges
), quarantine AS (
    SELECT ring, boot, ring_sequence, reason, message_id IS NOT NULL AS terminal, count(*) AS arrivals
    FROM ingestion.canrover_quarantine
    WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01'
    GROUP BY ring, boot, ring_sequence, reason, message_id IS NOT NULL
), timings AS (
    SELECT ring, boot, ring_sequence, outcome, count(*) AS attempts,
        count(*) FILTER (WHERE recovery) AS recovery
    FROM ingestion.canrover_receipt_timings
    WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01'
    GROUP BY ring, boot, ring_sequence, outcome
)
SELECT json_build_object(
    'accepted', coalesce((SELECT json_agg(accepted ORDER BY ring, boot, first) FROM accepted), '[]'),
    'quarantine', coalesce((SELECT json_agg(quarantine ORDER BY ring, boot, ring_sequence, reason, terminal)
        FROM quarantine), '[]'),
    'queue_stuck_raised', (SELECT count(*) FROM ingestion.canrover_snapshots
        WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01' AND queue_alert = 'raised'),
    'advisory_receipts', coalesce((SELECT sum(attempts) FROM timings), 0),
    'advisory_recovery', coalesce((SELECT sum(recovery) FROM timings), 0),
    'repeated_accepted_receipts', coalesce((SELECT json_agg(timings ORDER BY ring, boot, ring_sequence)
        FROM timings WHERE outcome = 'accepted' AND attempts > 1), '[]'),
    'subscriber', (SELECT json_build_object('generation', generation, 'state', state)
        FROM ingestion.mqtt_subscriber_evidence
        WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01')
);
