SELECT recent.generation AS "generation?",
    recent.claimed_at_ms AS "claimed_at_ms?",
    recent.closed_at_ms,
    recent.outcome,
    recent.worker_elapsed_us
FROM ingestion.replay_work w
    LEFT JOIN LATERAL (
        SELECT a.generation,
            a.claimed_at_ms,
            a.closed_at_ms,
            a.outcome,
            a.worker_elapsed_us
        FROM ingestion.replay_attempts a
        WHERE a.tenant_id = w.tenant_id
            AND a.message_id = w.message_id
        ORDER BY a.generation DESC
        LIMIT 17) recent ON TRUE
WHERE w.tenant_id = $1
    AND w.message_id = $2
ORDER BY recent.generation DESC
