-- Only installed versions under this exact actor's tenant telemetry grant.
SELECT t.position AS "position!", d.value_kind, d.canonical_unit,
       ($6::boolean AND EXISTS (
           SELECT 1
           FROM metadata.signal_binding_revisions b
           JOIN history.asset_property_changes h
             ON h.tenant_id=b.tenant_id AND h.binding_id=b.binding_id AND h.binding_revision=b.revision
           WHERE b.tenant_id=$1 AND b.target_asset_id=t.asset
             AND b.target_property_id=t.property AND b.target_property_version=t.version
             AND h.event_at_ms IS NULL
       )) AS "archived!"
FROM unnest($2::text[], $3::text[], $4::bigint[]) WITH ORDINALITY AS t(asset, property, version, position)
JOIN metadata.assets a ON a.tenant_id=$1 AND a.asset_id=t.asset
JOIN metadata.asset_type_properties p
  ON p.tenant_id=a.tenant_id AND p.type_id=a.type_id AND p.type_version=a.type_version
 AND p.property_id=t.property AND p.property_version=t.version
JOIN metadata.property_definitions d
  ON d.tenant_id=p.tenant_id AND d.property_id=p.property_id AND d.version=p.property_version
JOIN identity.tenant_action_grants g
  ON g.tenant_id=a.tenant_id AND g.actor_id=$5 AND g.action='telemetry.read'
ORDER BY t.position
