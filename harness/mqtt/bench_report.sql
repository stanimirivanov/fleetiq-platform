-- Aggregate evidence only. A successful receipt PUBACK cannot prove flash release.
WITH ordered AS (
    SELECT *, lag(sq) OVER (PARTITION BY ring, boot ORDER BY ordinal) AS previous,
        sq - row_number() OVER (PARTITION BY ring, boot ORDER BY sq) AS span
    FROM bench.records
), spans AS (
    SELECT ring, boot, min(sq) AS first, max(sq) AS last, count(*) AS records,
        count(*) FILTER (WHERE history) AS history_first,
        count(*) FILTER (WHERE qos = 0) AS qos_zero_first
    FROM ordered GROUP BY ring, boot, span
), ranges AS (
    SELECT *, first - lag(last) OVER (PARTITION BY ring, boot ORDER BY first) - 1 AS internal_gap_before
    FROM spans
), reversals AS (
    SELECT ring, boot, previous, sq FROM ordered WHERE previous > sq
), exceptions AS (
    SELECT disposition, ring, boot, sq, count(*) AS arrivals FROM bench.deliveries
    WHERE disposition <> 'accepted' GROUP BY disposition, ring, boot, sq
), missing AS (
    SELECT d.ordinal, d.ring, d.boot, d.sq, d.disposition
    FROM bench.deliveries d LEFT JOIN bench.receipts r ON r.delivery = d.ordinal
    WHERE d.qos = 1 AND d.disposition <> 'unsupported' AND r.delivery IS NULL
), sources AS (
    SELECT frame->>'bus' AS bus, frame->>'slot' AS slot, count(*) AS frames
    FROM bench.records CROSS JOIN LATERAL jsonb_array_elements(frames) AS frame
    GROUP BY 1, 2
)
SELECT json_build_object(
    'mode', 'plaintext-engineering-only',
    'connections', (SELECT count(*) FROM bench.connections),
    'resumed', (SELECT count(*) FROM bench.connections WHERE resumed),
    'accepted', coalesce((SELECT json_agg(ranges ORDER BY ring, boot, first) FROM ranges), '[]'),
    'order_reversals', coalesce((SELECT json_agg(reversals ORDER BY ring, boot, sq) FROM reversals), '[]'),
    'exceptions', coalesce((SELECT json_agg(exceptions ORDER BY disposition, ring, boot, sq) FROM exceptions), '[]'),
    'sources', coalesce((SELECT json_agg(sources ORDER BY bus) FROM sources), '[]'),
    'queue_stuck_raised', (SELECT count(*) FROM bench.snapshots WHERE stuck),
    'latest_windows', (SELECT windows FROM bench.snapshots WHERE windows IS NOT NULL ORDER BY ordinal DESC LIMIT 1),
    'receipt_pubacks', (SELECT count(*) FROM bench.receipts),
    'missing_receipt_pubacks', coalesce((SELECT json_agg(missing ORDER BY ordinal) FROM missing), '[]'),
    'recovery_deliveries', (SELECT count(*) FROM bench.deliveries WHERE suffix = 'recover')
);
