SELECT c.policy_revision,
    t.is_active tenant_active,
    a.is_active actor_active,
    (
        SELECT max(revision)
        FROM history.lifecycle_policies
        WHERE tenant_id = c.tenant_id) latest,
    j.object_sha256,
    j.object_bytes
FROM history.retention_controls c
    JOIN metadata.tenants t USING (tenant_id)
    JOIN identity.actors a USING (actor_id)
    LEFT JOIN history.archive_jobs j ON j.tenant_id = c.tenant_id
        AND j.job_id = $2
WHERE c.tenant_id = $1
