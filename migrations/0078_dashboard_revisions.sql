-- Tenant-owned dashboard documents. Expand both closed action lists without
-- granting rights to any actor. ALTER takes exclusive locks and checks existing
-- grants and audit rows. Schedule for the size of those two tables.
ALTER TABLE identity.tenant_action_grants DROP CONSTRAINT ck_tenant_action_grants_action;
ALTER TABLE identity.tenant_action_grants ADD CONSTRAINT ck_tenant_action_grants_action
    CHECK (action IN ('metadata.read','metadata.manage','access.manage','protocol.manage','telemetry.read','analytics.manage','alerts.read','alerts.manage','alerts.acknowledge','operations.read','operations.manage','dashboards.read','dashboards.create','dashboards.edit'));
ALTER TABLE identity.tenant_access_changes DROP CONSTRAINT ck_tenant_access_changes_action;
ALTER TABLE identity.tenant_access_changes ADD CONSTRAINT ck_tenant_access_changes_action
    CHECK (action IN ('metadata.read','metadata.manage','access.manage','protocol.manage','telemetry.read','analytics.manage','alerts.read','alerts.manage','alerts.acknowledge','operations.read','operations.manage','dashboards.read','dashboards.create','dashboards.edit'));

-- Only presentation labels and exact property requirements are portable.
-- The viewer resolves these against the selected asset under separate authority.
CREATE FUNCTION metadata.valid_dashboard_v1(doc JSONB)
RETURNS BOOLEAN LANGUAGE plpgsql IMMUTABLE STRICT AS $$
DECLARE panel JSONB;
BEGIN
    IF jsonb_typeof(doc) <> 'object' OR NOT doc ?& ARRAY['schema_version','title','panels']
       OR doc - ARRAY['schema_version','title','panels'] <> '{}'::jsonb
       OR doc->'schema_version' <> '1'::jsonb
       OR jsonb_typeof(doc->'title') <> 'string'
       OR NOT metadata.is_valid_identifier(doc->>'title')
       OR jsonb_typeof(doc->'panels') <> 'array'
    THEN RETURN FALSE; END IF;
    IF jsonb_array_length(doc->'panels') NOT BETWEEN 1 AND 20 THEN RETURN FALSE; END IF;
    FOR panel IN SELECT * FROM jsonb_array_elements(doc->'panels') LOOP
        IF jsonb_typeof(panel) <> 'object' OR NOT panel ?& ARRAY['label','property_id','version']
           OR panel - ARRAY['label','property_id','version'] <> '{}'::jsonb
           OR jsonb_typeof(panel->'label') <> 'string' OR NOT metadata.is_valid_identifier(panel->>'label')
           OR jsonb_typeof(panel->'property_id') <> 'string' OR NOT metadata.is_valid_identifier(panel->>'property_id')
           OR panel->>'property_id' IN ('.','..')
           OR jsonb_typeof(panel->'version') <> 'number'
           OR (panel->>'version') !~ '^[1-9][0-9]{0,9}$'
        THEN RETURN FALSE; END IF;
        IF (panel->>'version')::BIGINT > 4294967295 THEN RETURN FALSE; END IF;
    END LOOP;
    RETURN TRUE;
END;
$$;
COMMENT ON FUNCTION metadata.valid_dashboard_v1 IS 'Closed, bounded single-value layout. No asset references, scripts or telemetry payloads.';

CREATE TABLE metadata.dashboard_revisions (
    tenant_id TEXT NOT NULL REFERENCES metadata.tenants(tenant_id),
    dashboard_id TEXT NOT NULL CHECK (metadata.is_valid_identifier(dashboard_id) AND dashboard_id NOT IN ('.','..')),
    revision BIGINT NOT NULL CHECK (revision BETWEEN 1 AND 4294967295),
    predecessor BIGINT GENERATED ALWAYS AS (NULLIF(revision - 1, 0)) STORED,
    definition JSONB NOT NULL CHECK (metadata.valid_dashboard_v1(definition)),
    actor_id TEXT NOT NULL REFERENCES identity.actors(actor_id),
    recorded_at_ms BIGINT NOT NULL DEFAULT floor(extract(epoch FROM clock_timestamp()) * 1000)::BIGINT,
    PRIMARY KEY (tenant_id, dashboard_id, revision),
    FOREIGN KEY (tenant_id, dashboard_id, predecessor)
        REFERENCES metadata.dashboard_revisions (tenant_id, dashboard_id, revision)
);
COMMENT ON TABLE metadata.dashboard_revisions IS 'Append-only tenant dashboard drafts. Highest revision is the current draft. No activation or telemetry rights.';
COMMENT ON COLUMN metadata.dashboard_revisions.predecessor IS 'Immediate prior revision in this tenant and dashboard. Only revision one has no predecessor.';
COMMENT ON COLUMN metadata.dashboard_revisions.recorded_at_ms IS 'Database receipt time in Unix milliseconds. Retries keep the original value.';

CREATE FUNCTION metadata.reject_dashboard_change() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Immutable dashboard revision' USING ERRCODE = '55000';
END;
$$;
CREATE TRIGGER dashboard_immutable BEFORE UPDATE OR DELETE ON metadata.dashboard_revisions
    FOR EACH ROW EXECUTE FUNCTION metadata.reject_dashboard_change();

-- Check current authority under share locks in the same statement as the insert.
-- The unique index arbitrates concurrent authors. After a conflict compare the
-- immutable winner under a fresh READ COMMITTED snapshot.
CREATE FUNCTION metadata.append_dashboard(t TEXT, d TEXT, r BIGINT, a TEXT, doc JSONB)
RETURNS BOOLEAN LANGUAGE plpgsql AS $$
BEGIN
    PERFORM 1 FROM identity.tenant_action_grants g JOIN identity.actors actor USING(actor_id)
        JOIN metadata.tenants tenant USING(tenant_id)
        WHERE g.tenant_id=t AND g.actor_id=a AND actor.is_active AND tenant.is_active
          AND g.action=CASE WHEN r=1 THEN 'dashboards.create' ELSE 'dashboards.edit' END
        FOR SHARE OF g, actor, tenant;
    IF NOT FOUND THEN RAISE EXCEPTION 'Dashboard authority unavailable' USING ERRCODE='42501'; END IF;
    IF r > 1 AND NOT EXISTS (
        SELECT 1 FROM metadata.dashboard_revisions
        WHERE tenant_id=t AND dashboard_id=d AND revision=r-1
    ) THEN RETURN FALSE; END IF;
    INSERT INTO metadata.dashboard_revisions(tenant_id, dashboard_id, revision, actor_id, definition)
    VALUES (t, d, r, a, doc) ON CONFLICT DO NOTHING;
    IF FOUND THEN RETURN TRUE; END IF;
    RETURN EXISTS (SELECT 1 FROM metadata.dashboard_revisions
        WHERE tenant_id=t AND dashboard_id=d AND revision=r AND actor_id=a AND definition=doc);
END;
$$;
COMMENT ON FUNCTION metadata.append_dashboard IS 'Append or retry an identical same-author revision. False means gap or conflict. Uses caller privileges.';
