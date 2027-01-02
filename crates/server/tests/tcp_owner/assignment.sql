INSERT INTO ingestion.tcp_bench_assignments (
    tenant_id, device_asset_id, channel_id, route_revision, catalogue, valid_from_ms,
    valid_until_ms, uncertainty_ms
)
VALUES ('tenant-a', 'device-a', 'bench', 1, $1, 1700000000000, 1700000001000, $2);
