-- A single snapshot of this run's dedicated database. Ranges cover accepted
-- first copies. Unknown leading, trailing and cross-boot gaps require board data.
WITH claims AS (
    SELECT a.tenant_id, a.message_id, min(a.ordinal) AS first_seen, count(*) - 1 AS repeats
    FROM joint.attempts a
    WHERE a.tenant_id = 'tenant-a' AND NOT a.conflict AND NOT EXISTS (
        SELECT 1 FROM joint.attempts c
        WHERE c.tenant_id = a.tenant_id AND c.message_id = a.message_id
            AND c.transaction_id = a.transaction_id AND c.conflict)
    GROUP BY a.tenant_id, a.message_id
), events AS (
    SELECT ring, boot, ring_sequence, history, qos, repeats,
        lag(ring_sequence) OVER (PARTITION BY ring, boot ORDER BY first_seen) AS previous,
        ring_sequence - row_number() OVER (PARTITION BY ring, boot ORDER BY ring_sequence) AS span
    FROM ingestion.canrover_events LEFT JOIN claims USING (tenant_id, message_id)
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
), duplicates AS (
    SELECT ring, boot, ring_sequence, repeats FROM events WHERE repeats > 0
), reversals AS (
    SELECT ring, boot, previous, ring_sequence FROM events WHERE previous > ring_sequence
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
    'untracked_winners', (SELECT count(*) FROM events WHERE repeats IS NULL),
    'accepted_repeats', coalesce((SELECT json_agg(duplicates ORDER BY ring, boot, ring_sequence)
        FROM duplicates), '[]'),
    'order_reversals', coalesce((SELECT json_agg(reversals ORDER BY ring, boot, ring_sequence)
        FROM reversals), '[]'),
    'pending_outputs', (SELECT coalesce(sum(message_count - ordinal), 0)
        FROM ingestion.canrover_publications WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01'),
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
