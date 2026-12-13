-- Synthetic data installed while only the published 58-entry schema exists.
INSERT INTO metadata.tenants (tenant_id) VALUES ('tenant-a'), ('tenant-b');

INSERT INTO metadata.property_definitions
    (tenant_id, property_id, version, display_name, value_kind, canonical_unit)
VALUES ('tenant-a', 'electrical.voltage', 1, 'Voltage', 'integer', 'volt');
INSERT INTO metadata.asset_type_definitions
    (tenant_id, type_id, version, display_name, property_count)
VALUES ('tenant-a', 'equipment', 1, 'Equipment', 1),
       ('tenant-b', 'equipment', 1, 'Equipment', 0);
INSERT INTO metadata.asset_type_properties
    (tenant_id, type_id, type_version, property_id, property_version, property_ordinal)
VALUES ('tenant-a', 'equipment', 1, 'electrical.voltage', 1, 1);
INSERT INTO metadata.assets (tenant_id, asset_id, type_id, type_version, display_name)
VALUES ('tenant-a', 'gateway-a', 'equipment', 1, 'Gateway A'),
       ('tenant-b', 'gateway-b', 'equipment', 1, 'Gateway B');
INSERT INTO metadata.communication_devices (tenant_id, device_asset_id)
VALUES ('tenant-a', 'gateway-a'), ('tenant-b', 'gateway-b');
INSERT INTO metadata.device_endpoints
    (tenant_id, device_asset_id, endpoint_id, endpoint_kind_id, display_name, endpoint_ordinal)
VALUES ('tenant-a', 'gateway-a', 'can-primary', 'can', 'CAN', 1);
INSERT INTO metadata.signal_bindings (tenant_id, binding_id, latest_revision)
VALUES ('tenant-a', 'voltage', 1);
INSERT INTO metadata.signal_binding_revisions
    (tenant_id, binding_id, revision, recorded_at_ms, source_device_asset_id,
     source_endpoint_id, source_signal_id, target_asset_id, target_property_id,
     target_property_version, effective_start_ms)
VALUES ('tenant-a', 'voltage', 1, 100, 'gateway-a', 'can-primary', 'bus.voltage',
        'gateway-a', 'electrical.voltage', 1, 0);

INSERT INTO ingestion.accepted_messages
    (tenant_id, message_id, device_asset_id, protocol_package_id, protocol_package_version,
     received_at_ms, payload)
VALUES ('tenant-a', 'message-1', 'gateway-a', 'vendor.protocol', '1', 2000, 'frame-a'),
       ('tenant-b', 'message-1', 'gateway-b', 'vendor.protocol', '1', 3000, 'frame-b');
INSERT INTO ingestion.decoded_message_results
    (tenant_id, message_id, protocol_package_id, protocol_package_version, observation_count)
VALUES ('tenant-a', 'message-1', 'vendor.protocol', '1', 1);
INSERT INTO ingestion.decoded_observations
    (tenant_id, message_id, protocol_package_id, protocol_package_version, output_index,
     endpoint_id, signal_id, device_recorded_at_ms, value_kind, value_integer, source_unit, quality)
VALUES ('tenant-a', 'message-1', 'vendor.protocol', '1', 0, 'can-primary',
        'bus.voltage', 1000, 'integer', 42, 'volt', 'good');
INSERT INTO history.asset_property_changes
    (tenant_id, message_id, protocol_package_id, protocol_package_version, output_index,
     binding_id, binding_revision, event_time_basis, event_at_ms, resolution_effective_at_ms,
     resolution_known_at_ms)
VALUES ('tenant-a', 'message-1', 'vendor.protocol', '1', 0, 'voltage', 1,
        'received_at', 2000, 1000, 150);
