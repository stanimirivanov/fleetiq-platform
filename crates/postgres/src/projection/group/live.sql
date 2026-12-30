SELECT message.message_id, message.protocol_package_id, message.protocol_package_version,
       observation.output_index, change.binding_id, change.binding_revision,
       change.event_time_basis, change.event_at_ms, change.resolution_effective_at_ms,
       change.resolution_known_at_ms, binding.target_asset_id, binding.target_property_id,
       binding.target_property_version, message.device_asset_id, message.received_at_ms,
       observation.endpoint_id, observation.signal_id, observation.device_recorded_at_ms,
       observation.acquisition_basis, observation.acquisition_at_ms,
       observation.value_kind, observation.value_boolean, observation.value_integer,
       observation.value_decimal, observation.value_text, observation.source_unit, observation.quality
-- Each lateral lookup uses a complete unique key. Keep these dependent on
-- the bounded target set even with stale tenant cardinality estimates after
-- a projection rebuild. A tenant-wide observation scan can otherwise drive
-- repeated joins of every requested target against unrelated history.
FROM unnest($2::text[], $3::text[], $4::bigint[]) AS t(asset, property, version)
CROSS JOIN LATERAL (
    SELECT i.tenant_id, i.message_id, i.protocol_package_id, i.protocol_package_version,
           i.output_index, i.binding_id, i.binding_revision, i.event_time_basis
    FROM projection.current_properties i
    WHERE i.tenant_id = $1 AND i.asset_id = t.asset
      AND i.property_id = t.property AND i.property_version = t.version
    LIMIT 1
) incumbent
CROSS JOIN LATERAL (
    SELECT h.binding_id, h.binding_revision, h.event_time_basis, h.event_at_ms,
           h.resolution_effective_at_ms, h.resolution_known_at_ms
    FROM history.asset_property_changes h
    WHERE h.tenant_id = incumbent.tenant_id AND h.message_id = incumbent.message_id
      AND h.protocol_package_id = incumbent.protocol_package_id
      AND h.protocol_package_version = incumbent.protocol_package_version
      AND h.output_index = incumbent.output_index AND h.binding_id = incumbent.binding_id
      AND h.binding_revision = incumbent.binding_revision AND h.event_time_basis = incumbent.event_time_basis
    LIMIT 1
) change
CROSS JOIN LATERAL (
    SELECT b.target_asset_id, b.target_property_id, b.target_property_version
    FROM metadata.signal_binding_revisions b
    WHERE b.tenant_id = incumbent.tenant_id AND b.binding_id = incumbent.binding_id
      AND b.revision = incumbent.binding_revision
    LIMIT 1
) binding
CROSS JOIN LATERAL (
    SELECT o.output_index, o.endpoint_id, o.signal_id, o.device_recorded_at_ms,
           o.acquisition_basis, o.acquisition_at_ms, o.value_kind, o.value_boolean,
           o.value_integer, o.value_decimal, o.value_text, o.source_unit, o.quality
    FROM ingestion.decoded_observations o
    WHERE o.tenant_id = incumbent.tenant_id AND o.message_id = incumbent.message_id
      AND o.protocol_package_id = incumbent.protocol_package_id
      AND o.protocol_package_version = incumbent.protocol_package_version
      AND o.output_index = incumbent.output_index
    LIMIT 1
) observation
CROSS JOIN LATERAL (
    SELECT m.message_id, m.protocol_package_id, m.protocol_package_version,
           m.device_asset_id, m.received_at_ms
    FROM ingestion.accepted_messages m
    WHERE m.tenant_id = incumbent.tenant_id AND m.message_id = incumbent.message_id
      AND m.protocol_package_id = incumbent.protocol_package_id
      AND m.protocol_package_version = incumbent.protocol_package_version
    LIMIT 1
) message
