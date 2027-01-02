INSERT INTO ingestion.protocol_artifacts (tenant_id, artifact_sha256, artifact_bytes)
VALUES ('tenant-a', sha256('fixture'::bytea), 'fixture'::bytea);
INSERT INTO metadata.protocol_package_releases (
    tenant_id, protocol_package_id, protocol_package_version, artifact_sha256, artifact_size_bytes
)
VALUES ('tenant-a', 'test.record', '1', sha256('fixture'::bytea), 7);
