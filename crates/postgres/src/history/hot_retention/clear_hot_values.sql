UPDATE
    history.asset_property_changes h
SET event_at_ms = NULL,
    resolution_effective_at_ms = NULL,
    resolution_known_at_ms = NULL
FROM history.archive_members m
WHERE m.tenant_id = $1
    AND m.job_id = $2
    AND (h.tenant_id,
        h.message_id,
        h.protocol_package_id,
        h.protocol_package_version,
        h.output_index,
        h.binding_id,
        h.binding_revision,
        h.event_time_basis) = (m.tenant_id,
        m.message_id,
        m.protocol_package_id,
        m.protocol_package_version,
        m.output_index,
        m.binding_id,
        m.binding_revision,
        m.event_time_basis)
