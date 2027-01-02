INSERT INTO metadata.tenants (tenant_id) VALUES ('tenant-a');
INSERT INTO identity.actors (actor_id) VALUES ('operator-a');
INSERT INTO metadata.asset_type_definitions (tenant_id, type_id, version, display_name, property_count)
VALUES ('tenant-a', 'equipment', 1, 'Equipment', 0);
INSERT INTO metadata.assets (tenant_id, asset_id, type_id, type_version, display_name)
VALUES ('tenant-a', 'device-a', 'equipment', 1, 'Device');
INSERT INTO metadata.communication_devices (tenant_id, device_asset_id)
VALUES ('tenant-a', 'device-a');
