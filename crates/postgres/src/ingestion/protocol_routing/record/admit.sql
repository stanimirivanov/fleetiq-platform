INSERT INTO ingestion.record_admissions (
    tenant_id, protocol_package_id, protocol_package_version, artifact_sha256,
    wit_world, policy_version, execution, actor_id, admitted_at_ms
)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
ON CONFLICT (tenant_id, protocol_package_id, protocol_package_version, wit_world, policy_version, execution)
    DO NOTHING;
