SELECT samples
FROM ingestion.tcp_decode_revisions
WHERE tenant_id = 'tenant-a' AND device_asset_id = 'device-a' AND copy_id = $1
    AND recorded_at <= (
        SELECT recorded_at FROM ingestion.tcp_decode_revisions
        WHERE tenant_id = 'tenant-a' AND device_asset_id = 'device-a' AND copy_id = $1 AND revision = 2
    )
ORDER BY revision DESC LIMIT 1;
