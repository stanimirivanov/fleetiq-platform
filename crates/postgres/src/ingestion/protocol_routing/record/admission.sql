SELECT admission_id
FROM ingestion.record_admissions
WHERE tenant_id = $1 AND protocol_package_id = $2 AND protocol_package_version = $3
    AND artifact_sha256 = $4 AND wit_world = $5 AND policy_version = $6 AND execution = $7;
