SELECT reservation_id
FROM history.work_reservations
WHERE tenant_id = $1
    AND reservation_id = $2
    AND policy_revision = $3
    AND reserved_bytes >= 2097152
    AND expires_at > clock_timestamp()
FOR UPDATE
