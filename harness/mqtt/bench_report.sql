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
), resets AS (
    -- An accepted reset is an E event. Its target may be either queue.
    SELECT DISTINCT reset_ring AS ring, boot
    FROM bench.records
    WHERE reset_ring IS NOT NULL
), boots AS (
    SELECT ring, boot FROM bench.records
    UNION
    SELECT ring, boot FROM resets
), epochs AS (
    -- A late report still applies from its creating boot, including when
    -- the affected queue had no deliveries until a later boot.
    SELECT b.ring, b.boot,
        count(r.boot) OVER (PARTITION BY b.ring ORDER BY b.boot) AS epoch
    FROM boots b
    LEFT JOIN resets r USING (ring, boot)
), first_sends AS (
    -- A live QoS 0 winner fixes custody but cannot prove backlog delivery.
    -- Count only the first matching send. Replays must not reorder a ring.
    SELECT r.ring, r.boot, r.sq, r.qos, e.epoch,
        min(d.ordinal) AS qos1_at,
        min(d.ordinal) FILTER (WHERE d.suffix = 'tlm/hist') AS history_at
    FROM bench.records r
    JOIN epochs e USING (ring, boot)
    LEFT JOIN bench.deliveries d
        ON (d.ring, d.boot, d.sq) = (r.ring, r.boot, r.sq)
        AND d.qos = 1 AND d.disposition IN ('accepted', 'repeat')
    GROUP BY r.ring, r.boot, r.sq, r.qos, e.epoch
), qos1_order AS (
    SELECT ring, boot, lag(sq) OVER (PARTITION BY ring, epoch ORDER BY qos1_at) AS previous, sq
    FROM first_sends WHERE qos1_at IS NOT NULL
), history_order AS (
    SELECT ring, boot, lag(sq) OVER (PARTITION BY ring, epoch ORDER BY history_at) AS previous, sq
    FROM first_sends WHERE history_at IS NOT NULL
), awaiting_qos1 AS (
    SELECT ring, boot, sq FROM first_sends WHERE qos1_at IS NULL
), awaiting_history AS (
    SELECT ring, boot, sq FROM first_sends WHERE qos = 0 AND history_at IS NULL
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
    'qos1_order_reversals', coalesce((SELECT json_agg(q ORDER BY ring, boot, sq)
        FROM qos1_order q WHERE previous > sq), '[]'),
    'history_order_reversals', coalesce((SELECT json_agg(h ORDER BY ring, boot, sq)
        FROM history_order h WHERE previous > sq), '[]'),
    'awaiting_qos1', coalesce((SELECT json_agg(a ORDER BY ring, boot, sq) FROM awaiting_qos1 a), '[]'),
    'awaiting_history', coalesce((SELECT json_agg(a ORDER BY ring, boot, sq) FROM awaiting_history a), '[]'),
    'exceptions', coalesce((SELECT json_agg(exceptions ORDER BY disposition, ring, boot, sq) FROM exceptions), '[]'),
    'sources', coalesce((SELECT json_agg(sources ORDER BY bus) FROM sources), '[]'),
    'queue_stuck_raised', (SELECT count(*) FROM bench.snapshots WHERE stuck),
    'latest_windows', (SELECT windows FROM bench.snapshots WHERE windows IS NOT NULL ORDER BY ordinal DESC LIMIT 1),
    'receipt_pubacks', (SELECT count(*) FROM bench.receipts),
    'missing_receipt_pubacks', coalesce((SELECT json_agg(missing ORDER BY ordinal) FROM missing), '[]'),
    'recovery_deliveries', (SELECT count(*) FROM bench.deliveries WHERE suffix = 'recover')
);
