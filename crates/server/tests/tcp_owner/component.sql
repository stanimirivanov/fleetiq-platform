WITH artifact AS (
    INSERT INTO ingestion.protocol_artifacts (tenant_id, artifact_sha256, artifact_bytes)
    VALUES ('tenant-a', sha256($1::bytea), $1)
    RETURNING tenant_id, artifact_sha256, artifact_bytes
)
INSERT INTO metadata.protocol_package_releases (
    tenant_id, protocol_package_id, protocol_package_version, artifact_sha256, artifact_size_bytes
)
SELECT tenant_id, 'test.record', '1', artifact_sha256, octet_length(artifact_bytes)
FROM artifact;
