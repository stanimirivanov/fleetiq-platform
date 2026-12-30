-- One sentinel per requested resource. Order by the complete interpretation key.
SELECT evidence.*
FROM unnest($2::text[], $3::text[], $4::bigint[]) WITH ORDINALITY AS t(asset, property, version, position)
CROSS JOIN LATERAL (
SELECT message.message_id, message.protocol_package_id, message.protocol_package_version,
       observation.output_index, change.binding_id, change.binding_revision,
       change.event_time_basis, change.event_at_ms, change.resolution_effective_at_ms,
       change.resolution_known_at_ms, binding.target_asset_id, binding.target_property_id,
       binding.target_property_version, message.device_asset_id, message.received_at_ms,
       observation.endpoint_id, observation.signal_id, observation.device_recorded_at_ms,
       observation.acquisition_basis, observation.acquisition_at_ms,
       observation.value_kind, observation.value_boolean, observation.value_integer,
       observation.value_decimal, observation.value_text, observation.source_unit, observation.quality
FROM metadata.signal_binding_revisions AS binding
JOIN history.asset_property_changes AS change
  ON change.tenant_id = binding.tenant_id AND change.binding_id = binding.binding_id
 AND change.binding_revision = binding.revision
JOIN ingestion.decoded_observations AS observation
  ON observation.tenant_id = change.tenant_id AND observation.message_id = change.message_id
 AND observation.protocol_package_id = change.protocol_package_id
 AND observation.protocol_package_version = change.protocol_package_version
 AND observation.output_index = change.output_index
JOIN ingestion.accepted_messages AS message
  ON message.tenant_id = observation.tenant_id AND message.message_id = observation.message_id
 AND message.protocol_package_id = observation.protocol_package_id
 AND message.protocol_package_version = observation.protocol_package_version
WHERE binding.tenant_id = $1 AND binding.target_asset_id = t.asset
  AND binding.target_property_id = t.property AND binding.target_property_version = t.version
  AND change.event_at_ms >= $5 AND change.event_at_ms < $6
ORDER BY change.event_at_ms DESC, change.message_id DESC, change.protocol_package_id DESC,
         change.protocol_package_version DESC, change.output_index DESC, change.binding_id DESC,
         change.binding_revision DESC, change.event_time_basis DESC
LIMIT $7
) evidence
ORDER BY t.position, evidence.event_at_ms DESC, evidence.message_id DESC, evidence.protocol_package_id DESC,
         evidence.protocol_package_version DESC, evidence.output_index DESC, evidence.binding_id DESC,
         evidence.binding_revision DESC, evidence.event_time_basis DESC
