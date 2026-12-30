INSERT INTO identity.actors (actor_id) VALUES ('reviewer');
INSERT INTO identity.external_actor_identities (authority_id, subject, actor_id)
VALUES ('workload','reviewer','reviewer');
INSERT INTO identity.tenant_action_grants (tenant_id,actor_id,action)
VALUES ('tenant-a','reviewer','dashboards.read'), ('tenant-a','reviewer','dashboards.review');
