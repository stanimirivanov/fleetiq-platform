SELECT coalesce((
        SELECT max(boot) FROM ingestion.queue_boundaries
        WHERE tenant_id = $1 AND device_asset_id = $2 AND queue = $4 AND boot <= creating
    ), 0) AS "period!"
FROM unnest($3::bigint[]) WITH ORDINALITY AS packet(creating, ordinal)
ORDER BY ordinal;
