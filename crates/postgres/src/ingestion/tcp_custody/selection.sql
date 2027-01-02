SELECT a.assignment AS "assignment?", a.catalogue AS "catalogue?",
    a.valid_from_ms AS "valid_from_ms?", a.valid_until_ms AS "valid_until_ms?",
    a.uncertainty_ms AS "uncertainty_ms?", history.generation AS "generation?"
FROM (
    SELECT max(generation) AS generation
    FROM ingestion.tcp_decode_revisions WHERE tenant_id = $1 AND device_asset_id = $2
) AS history
LEFT JOIN (
    SELECT assignment, catalogue, valid_from_ms, valid_until_ms, uncertainty_ms
    FROM ingestion.tcp_bench_assignments
    WHERE tenant_id = $1 AND device_asset_id = $2 AND channel_id = $3 AND route_revision = $4
    ORDER BY assignment DESC LIMIT 1
) AS a ON TRUE;
