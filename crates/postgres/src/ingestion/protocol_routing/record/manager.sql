SELECT t.tenant_id
FROM metadata.tenants t
JOIN identity.tenant_action_grants g USING (tenant_id)
JOIN identity.actors a USING (actor_id)
WHERE t.tenant_id = $1 AND g.actor_id = $2 AND g.action = 'protocol.manage'
    AND t.is_active AND a.is_active
FOR SHARE OF t, g, a;
