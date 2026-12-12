INSERT INTO metadata.signal_bindings (
    tenant_id,
    binding_id,
    latest_revision)
VALUES
    (
        'tenant-a',
        'binding-10',
        10),
    (
        'tenant-a',
        'binding-9',
        10);

INSERT INTO metadata.signal_binding_revisions (
    tenant_id,
    binding_id,
    revision,
    recorded_at_ms,
    source_device_asset_id,
    source_endpoint_id,
    source_signal_id,
    target_asset_id,
    target_property_id,
    target_property_version,
    effective_start_ms,
    effective_end_ms)
SELECT 'tenant-a',
    binding_id,
    revision,
    100 * revision,
    'gateway-1',
    'can-primary',
    'bus.voltage',
    'asset-a',
    'electrical.voltage',
    1,
    0,
    NULL
FROM (
VALUES ('binding-10'),
    ('binding-9')) AS binding (binding_id)
    CROSS JOIN generate_series(1, 10) AS revision;
