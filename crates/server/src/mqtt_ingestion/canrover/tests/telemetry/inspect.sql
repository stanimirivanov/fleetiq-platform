INSERT INTO identity.external_actor_identities (authority_id, subject, actor_id)
VALUES ('workload', 'operator', 'operator-a');
INSERT INTO identity.tenant_action_grants (tenant_id, actor_id, action)
VALUES ('tenant-a', 'operator-a', 'telemetry.read'),
       ('tenant-b', 'operator-a', 'metadata.read');
INSERT INTO metadata.device_endpoints
    (tenant_id, device_asset_id, endpoint_id, endpoint_kind_id, display_name, endpoint_ordinal)
VALUES ('tenant-a', 'device-a', 'a1', 'can', 'Slot a1', 1),
       ('tenant-a', 'device-a', 'a2', 'can', 'Slot a2', 2);
INSERT INTO metadata.property_definitions
    (tenant_id, property_id, version, display_name, value_kind, canonical_unit)
VALUES ('tenant-a', 'voltage', 1, 'Voltage', 'decimal', 'V'),
       ('tenant-a', 'mode', 1, 'Mode', 'integer', '1');
INSERT INTO metadata.asset_type_definitions
    (tenant_id, type_id, version, display_name, property_count)
VALUES ('tenant-a', 'battery', 1, 'Battery', 2);
INSERT INTO metadata.asset_type_properties
    (tenant_id, type_id, type_version, property_id, property_version, property_ordinal)
VALUES ('tenant-a', 'battery', 1, 'voltage', 1, 1),
       ('tenant-a', 'battery', 1, 'mode', 1, 2);
INSERT INTO metadata.assets (tenant_id, asset_id, type_id, type_version, display_name)
VALUES ('tenant-a', 'original', 'battery', 1, 'Original'),
       ('tenant-a', 'replacement', 'battery', 1, 'Replacement');
INSERT INTO metadata.signal_bindings (tenant_id, binding_id, latest_revision)
VALUES ('tenant-a', 'first', 1), ('tenant-a', 'next', 1),
       ('tenant-a', 'mode-old', 1), ('tenant-a', 'mode-new', 1),
       ('tenant-a', 'other-slot', 1), ('tenant-a', 'wrong-unit', 1), ('tenant-a', 'wrong-kind', 1);
INSERT INTO metadata.signal_binding_revisions
    (tenant_id, binding_id, revision, recorded_at_ms, source_device_asset_id, source_endpoint_id,
     source_signal_id, target_asset_id, target_property_id, target_property_version,
     effective_start_ms, effective_end_ms)
VALUES ('tenant-a', 'first', 1, 100, 'device-a', 'a1', 'battery.voltage', 'original',
        'voltage', 1, 0, 1798106400006),
       ('tenant-a', 'next', 1, 100, 'device-a', 'a1', 'battery.voltage', 'replacement',
        'voltage', 1, 1798106400006, NULL),
       ('tenant-a', 'mode-old', 1, 100, 'device-a', 'a1', 'battery.mode', 'original',
        'mode', 1, 0, 1798106400006),
       ('tenant-a', 'mode-new', 1, 100, 'device-a', 'a1', 'battery.mode', 'replacement',
        'mode', 1, 1798106400006, NULL),
       ('tenant-a', 'other-slot', 1, 100, 'device-a', 'a2', 'battery.soc', 'original',
        'voltage', 1, 0, NULL),
       ('tenant-a', 'wrong-unit', 1, 100, 'device-a', 'a1', 'battery.current', 'original',
        'voltage', 1, 0, NULL),
       ('tenant-a', 'wrong-kind', 1, 100, 'device-a', 'a1', 'battery.temperature', 'original',
        'voltage', 1, 0, NULL);
