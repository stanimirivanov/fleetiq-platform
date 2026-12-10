INSERT INTO history.retention_controls (
    tenant_id,
    policy_revision,
    actor_id)
SELECT t.tenant_id,
    p.revision,
    a.actor_id
FROM metadata.tenants t
    JOIN history.lifecycle_policies p USING (tenant_id)
    CROSS JOIN identity.actors a
WHERE t.tenant_id = $1
    AND t.is_active
    AND a.actor_id = $3
    AND a.is_active
    AND p.revision = $2
    AND p.hot_days IS NOT NULL
    AND p.revision = (
        SELECT max(revision)
        FROM history.lifecycle_policies
        WHERE tenant_id = $1)
ON CONFLICT (tenant_id)
    DO UPDATE SET
        policy_revision = EXCLUDED.policy_revision,
        actor_id = EXCLUDED.actor_id
