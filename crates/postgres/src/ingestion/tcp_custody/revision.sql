INSERT INTO ingestion.tcp_decode_revisions (
    tenant_id, device_asset_id, copy_id, revision, assignment, samples, winner_ms, alarm_active, recorded_at
)
SELECT $1, $2, $3, $4, $5, $6, $7, $8,
    greatest(clock_timestamp(), max(recorded_at) + INTERVAL '1 microsecond')
FROM ingestion.tcp_decode_revisions
WHERE tenant_id = $1 AND device_asset_id = $2 AND copy_id = $3
HAVING coalesce(max(revision), 0) = $4 - 1
RETURNING revision;
