WITH evaluation AS MATERIALIZED (
    SELECT tenant_id,
        calculator_id,
        calculator_version,
        scope_asset_id,
        replay_key
    FROM analytics.evaluations
    WHERE tenant_id = $1
        AND evaluation_id = $3
),
member AS MATERIALIZED (
    SELECT d.input_id,
        d.input_version,
        (i.item ->> 1)::bigint AS event_at_ms,
        (e.replay_key ->> 'known')::bigint AS known_at_ms
    FROM evaluation e
        JOIN analytics.calculator_definitions d USING (tenant_id, calculator_id, calculator_version)
        CROSS JOIN LATERAL jsonb_array_elements(e.replay_key -> 'inputs') i(item)
    WHERE e.scope_asset_id = $2
        AND i.item ->> 0 = $4
)
SELECT m.input_id AS "property_id!",
    m.input_version AS "property_version!",
    m.event_at_ms AS "event_at_ms!",
    found.message_id AS "message_id?",
    found.protocol_package_id AS "package_id?",
    found.protocol_package_version AS "package_version?",
    found.output_index AS "output_index?",
    found.binding_id AS "binding_id?",
    found.binding_revision::text AS "revision?",
    found.event_time_basis AS "basis?"
FROM member m
    LEFT JOIN LATERAL (
        SELECT h.message_id,
            h.protocol_package_id,
            h.protocol_package_version,
            h.output_index,
            h.binding_id,
            h.binding_revision,
            h.event_time_basis
        FROM history.asset_property_changes h
            JOIN metadata.signal_binding_revisions b ON b.tenant_id = h.tenant_id
                AND b.binding_id = h.binding_id
                AND b.revision = h.binding_revision
        WHERE h.tenant_id = $1
            AND analytics.semantic_evidence_id (h.tenant_id, h.message_id, h.protocol_package_id, h.protocol_package_version, h.output_index, h.binding_id, h.binding_revision, h.event_time_basis) = $4
            AND h.event_at_ms = m.event_at_ms
            AND h.resolution_known_at_ms <= m.known_at_ms
            AND b.target_asset_id = $2
            AND b.target_property_id = m.input_id
            AND b.target_property_version = m.input_version
        LIMIT 2) found ON TRUE
LIMIT 2
