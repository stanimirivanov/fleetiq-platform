SELECT records
FROM history.retention_receipts
WHERE tenant_id = $1
    AND manifest_id = $2
    AND policy_revision = $3
