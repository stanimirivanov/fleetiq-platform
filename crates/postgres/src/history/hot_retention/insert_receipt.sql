INSERT INTO history.retention_receipts (
    tenant_id,
    manifest_id,
    policy_revision,
    actor_id,
    records,
    reservation_id)
SELECT tenant_id,
    $2,
    policy_revision,
    actor_id,
    $4,
    $5
FROM history.retention_controls
WHERE tenant_id = $1
    AND policy_revision = $3
