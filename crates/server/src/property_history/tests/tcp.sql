INSERT INTO identity.external_actor_identities (authority_id, subject, actor_id)
VALUES ('workload', 'operator', 'operator-a');
INSERT INTO identity.tenant_action_grants (tenant_id, actor_id, action)
VALUES ('tenant-a', 'operator-a', 'telemetry.read');
INSERT INTO metadata.property_definitions (tenant_id, property_id, version, display_name, value_kind)
VALUES ('tenant-a', 'bench.level', 1, 'Bench level', 'decimal');
INSERT INTO metadata.asset_type_definitions (tenant_id, type_id, version, display_name, property_count)
VALUES ('tenant-a', 'bench', 1, 'Bench', 1);
INSERT INTO metadata.asset_type_properties (
    tenant_id, type_id, type_version, property_id, property_version, property_ordinal
)
VALUES ('tenant-a', 'bench', 1, 'bench.level', 1, 1);
INSERT INTO metadata.assets (tenant_id, asset_id, type_id, type_version, display_name)
VALUES ('tenant-a', 'asset-a', 'bench', 1, 'Bench');
INSERT INTO metadata.device_endpoints (
    tenant_id, device_asset_id, endpoint_id, endpoint_kind_id, display_name, endpoint_ordinal
)
VALUES ('tenant-a', 'device-a', 'can0', 'can', 'CAN0', 1);
INSERT INTO metadata.signal_bindings (tenant_id, binding_id, latest_revision)
VALUES ('tenant-a', 'level-binding', 1);
INSERT INTO metadata.signal_binding_revisions (
    tenant_id, binding_id, revision, recorded_at_ms, source_device_asset_id, source_endpoint_id,
    source_signal_id, target_asset_id, target_property_id, target_property_version, effective_start_ms
)
VALUES ('tenant-a', 'level-binding', 1, 100, 'device-a', 'can0', 'bench.level', 'asset-a', 'bench.level', 1, 0);
