-- Only in the drill's freshly migrated database, after identity-v1 admission.
BEGIN;
INSERT INTO metadata.tenants (tenant_id) VALUES ('tenant-a');
INSERT INTO identity.actors (actor_id) VALUES ('operator-a');
INSERT INTO metadata.asset_type_definitions (tenant_id, type_id, version, display_name, property_count)
VALUES ('tenant-a', 'equipment', 1, 'Equipment', 0);
INSERT INTO metadata.assets (tenant_id, asset_id, type_id, type_version, display_name)
VALUES ('tenant-a', 'asset-01', 'equipment', 1, 'Device');
INSERT INTO metadata.communication_devices (tenant_id, device_asset_id)
VALUES ('tenant-a', 'asset-01');
INSERT INTO metadata.asset_external_identifiers
    (tenant_id, asset_id, identifier_kind, authority, identifier_value)
VALUES ('tenant-a', 'asset-01', 'gateway', 'lab', 'gw01');

INSERT INTO ingestion.protocol_artifacts (tenant_id, artifact_sha256, artifact_bytes)
SELECT 'tenant-a', sha256(bytes), bytes
FROM (SELECT decode(:'artifact', 'hex') AS bytes) AS component;
INSERT INTO metadata.protocol_package_releases
    (tenant_id, protocol_package_id, protocol_package_version, artifact_sha256, artifact_size_bytes)
SELECT tenant_id, 'synthetic.mqtt-gateway', '1', artifact_sha256, octet_length(artifact_bytes)
FROM ingestion.protocol_artifacts;
INSERT INTO ingestion.protocol_admissions
    (tenant_id, protocol_package_id, protocol_package_version, artifact_sha256,
        wit_world, policy_version, actor_id, admitted_at_ms)
SELECT tenant_id, protocol_package_id, protocol_package_version, artifact_sha256,
    'identity-v1', 1, 'operator-a', 1
FROM metadata.protocol_package_releases;
INSERT INTO ingestion.protocol_route_heads (tenant_id, device_asset_id, channel_id, revision)
VALUES ('tenant-a', 'asset-01', 'lab-a', 0);
UPDATE ingestion.protocol_route_heads
SET revision = 1
WHERE tenant_id = 'tenant-a' AND device_asset_id = 'asset-01' AND channel_id = 'lab-a';
INSERT INTO ingestion.protocol_route_revisions
    (tenant_id, device_asset_id, channel_id, revision, protocol_package_id,
        protocol_package_version, wit_world, policy_version, actor_id, recorded_at_ms)
VALUES ('tenant-a', 'asset-01', 'lab-a', 1, 'synthetic.mqtt-gateway',
    '1', 'identity-v1', 1, 'operator-a', 2);
COMMIT;
