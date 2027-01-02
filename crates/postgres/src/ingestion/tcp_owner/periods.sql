SELECT EXISTS (
    SELECT 1 FROM unnest($4::bigint[], $5::bigint[]) AS claims(creating, proposed)
    WHERE proposed IS DISTINCT FROM coalesce((
        SELECT max(boot) FROM ingestion.queue_boundaries
        WHERE tenant_id = $1 AND device_asset_id = $2 AND queue = $3 AND boot <= creating
    ), 0)
) AS "stale!";
