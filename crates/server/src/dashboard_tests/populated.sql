-- Local disposable qualification only.
BEGIN;
INSERT INTO metadata.assets (tenant_id,asset_id,type_id,type_version,display_name)
SELECT 'tenant-a','unit-'||n,'equipment',1,'Unit '||n FROM generate_series(0,99) AS n;
INSERT INTO metadata.signal_bindings (tenant_id,binding_id,latest_revision)
SELECT 'tenant-a','supply-'||n,1 FROM generate_series(0,99) AS n;
INSERT INTO metadata.signal_binding_revisions
    (tenant_id,binding_id,revision,recorded_at_ms,source_device_asset_id,source_endpoint_id,
     source_signal_id,target_asset_id,target_property_id,target_property_version,effective_start_ms)
SELECT 'tenant-a','supply-'||n,1,100,'gateway-1','can-primary','supply-'||n,
       'unit-'||n,'electrical.voltage',1,0 FROM generate_series(0,99) AS n;
INSERT INTO ingestion.accepted_messages
    (tenant_id, message_id, device_asset_id, protocol_package_id, protocol_package_version,
     received_at_ms, payload)
VALUES ('tenant-a', 'fleet', 'gateway-1', 'vendor.protocol', '1', 3000, 'synthetic'::bytea);
INSERT INTO ingestion.decoded_message_results
    (tenant_id, message_id, protocol_package_id, protocol_package_version, observation_count)
VALUES ('tenant-a', 'fleet', 'vendor.protocol', '1', 100);
INSERT INTO ingestion.decoded_observations
    (tenant_id, message_id, protocol_package_id, protocol_package_version, output_index,
     endpoint_id, signal_id, device_recorded_at_ms, value_kind, value_integer, source_unit, quality)
SELECT 'tenant-a', 'fleet', 'vendor.protocol', '1', n, 'can-primary', 'supply-'||n,
       1500 + n, 'integer', 100 + n, 'volt', 'good'
FROM generate_series(0,99) AS n;

INSERT INTO history.asset_property_changes
    (tenant_id, message_id, protocol_package_id, protocol_package_version, output_index, binding_id,
     binding_revision, event_time_basis, event_at_ms, resolution_effective_at_ms, resolution_known_at_ms)
SELECT tenant_id, message_id, protocol_package_id, protocol_package_version, output_index, signal_id,
       1, 'device_recorded', device_recorded_at_ms, device_recorded_at_ms,
       3000
FROM ingestion.decoded_observations
WHERE tenant_id = 'tenant-a' AND message_id = 'fleet';
COMMIT;
