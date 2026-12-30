-- Personal widths for assigned equipment. Expand both closed action lists without
-- granting rights to any actor. ALTER takes exclusive locks and checks existing
-- grants and audit rows. Schedule for the size of those two tables.
ALTER TABLE identity.tenant_action_grants DROP CONSTRAINT ck_tenant_action_grants_action;
ALTER TABLE identity.tenant_action_grants ADD CONSTRAINT ck_tenant_action_grants_action
    CHECK (action IN ('metadata.read','metadata.manage','access.manage','protocol.manage','telemetry.read','analytics.manage','alerts.read','alerts.manage','alerts.acknowledge','operations.read','operations.manage','dashboards.read','dashboards.create','dashboards.edit','dashboards.review','dashboards.publish','dashboards.distribute','dashboards.install','dashboards.assign','dashboards.personalize'));
ALTER TABLE identity.tenant_access_changes DROP CONSTRAINT ck_tenant_access_changes_action;
ALTER TABLE identity.tenant_access_changes ADD CONSTRAINT ck_tenant_access_changes_action
    CHECK (action IN ('metadata.read','metadata.manage','access.manage','protocol.manage','telemetry.read','analytics.manage','alerts.read','alerts.manage','alerts.acknowledge','operations.read','operations.manage','dashboards.read','dashboards.create','dashboards.edit','dashboards.review','dashboards.publish','dashboards.distribute','dashboards.install','dashboards.assign','dashboards.personalize'));

-- Append presentation edits separately from manufacturer bytes and assignment
-- history. An empty owner denotes the shared layer, never a valid actor ID.
CREATE TABLE metadata.dashboard_layouts (
    tenant_id TEXT NOT NULL,
    dashboard_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    owner_id TEXT NOT NULL,
    revision BIGINT NOT NULL CHECK (revision BETWEEN 1 AND 4294967295),
    previous BIGINT GENERATED ALWAYS AS (nullif(revision-1,0)) STORED,
    generation BIGINT NOT NULL,
    actor_id TEXT NOT NULL REFERENCES identity.actors(actor_id),
    recorded_at_ms BIGINT NOT NULL DEFAULT floor(extract(epoch FROM clock_timestamp()) * 1000)::BIGINT,
    edits JSONB NOT NULL CHECK (jsonb_typeof(edits)='array' AND jsonb_array_length(edits)<=40),
    CHECK (owner_id='' OR owner_id=actor_id),
    PRIMARY KEY (tenant_id,dashboard_id,asset_id,owner_id,revision),
    FOREIGN KEY (tenant_id,dashboard_id,asset_id,generation)
        REFERENCES metadata.dashboard_assignments(tenant_id,dashboard_id,asset_id,generation),
    FOREIGN KEY (tenant_id,dashboard_id,asset_id,owner_id,previous)
        REFERENCES metadata.dashboard_layouts(tenant_id,dashboard_id,asset_id,owner_id,revision)
);
COMMENT ON TABLE metadata.dashboard_layouts IS 'Consecutive equipment layout edits against an immutable assignment. Empty edits reset the layer.';
COMMENT ON COLUMN metadata.dashboard_layouts.owner_id IS 'Empty for customer layouts, otherwise the authenticated actor for private widths.';
CREATE TRIGGER dashboard_immutable BEFORE UPDATE OR DELETE ON metadata.dashboard_layouts
    FOR EACH ROW EXECUTE FUNCTION metadata.reject_dashboard_change();

CREATE FUNCTION metadata.dashboard_layout(t TEXT,d TEXT,a TEXT,cmd JSONB)
RETURNS JSONB LANGUAGE plpgsql AS $$
DECLARE
    equipment TEXT := cmd->>'asset_id';
    layer_name TEXT := cmd->>'layer';
    principal TEXT := CASE WHEN layer_name='personal' THEN a ELSE '' END;
    writing BOOLEAN := cmd->>'action'='save_layout';
    expected BIGINT := (cmd->>'revision')::BIGINT;
    head metadata.dashboard_layouts;
    base metadata.dashboard_assignments;
    doc JSONB;
    edits_in JSONB := cmd->'edits';
BEGIN
    PERFORM metadata.dashboard_authority(t,a,'dashboards.read');
    PERFORM metadata.dashboard_authority(t,a,'metadata.read');
    IF layer_name='personal' THEN
        PERFORM metadata.dashboard_authority(t,a,'dashboards.personalize');
    ELSIF layer_name='customer' THEN
        IF writing THEN PERFORM metadata.dashboard_authority(t,a,'dashboards.assign'); END IF;
    ELSE RETURN NULL;
    END IF;
    IF writing THEN
        PERFORM 1 FROM metadata.assets WHERE tenant_id=t AND asset_id=equipment FOR NO KEY UPDATE;
    ELSE
        PERFORM 1 FROM metadata.assets WHERE tenant_id=t AND asset_id=equipment;
    END IF;
    IF NOT FOUND THEN RETURN NULL; END IF;
    SELECT * INTO head FROM metadata.dashboard_layouts
        WHERE tenant_id=t AND dashboard_id=d AND asset_id=equipment AND owner_id=principal
          AND (writing OR expected=0 OR revision=expected)
        ORDER BY revision DESC LIMIT 1;
    IF NOT FOUND AND NOT writing THEN
        IF expected<>0 THEN RETURN NULL; END IF;
        RETURN jsonb_build_object('layer',layer_name,'revision',0,'generation',0,
            'digest',NULL,'manifest',NULL,'edits','[]'::jsonb);
    END IF;
    SELECT * INTO base FROM metadata.dashboard_assignments
        WHERE tenant_id=t AND dashboard_id=d AND asset_id=equipment
          AND (writing OR generation=head.generation)
        ORDER BY generation DESC LIMIT 1;
    IF NOT FOUND OR base.digest IS NULL THEN RETURN NULL; END IF;
    SELECT manifest INTO doc FROM metadata.dashboard_installs
        WHERE tenant_id=t AND dashboard_id=d AND digest=base.digest;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF writing THEN
        IF base.generation IS DISTINCT FROM (cmd->>'generation')::BIGINT
           OR base.digest IS DISTINCT FROM (cmd->>'digest')
           OR expected=4294967295 THEN RETURN NULL; END IF;
        IF EXISTS (SELECT 1 FROM jsonb_array_elements(edits_in) e
            WHERE (e->>'panel')::INT NOT BETWEEN 1 AND jsonb_array_length(
                coalesce(doc->'definition'->'layout',doc->'definition')->'panels'))
            THEN RETURN NULL; END IF;
        IF expected=coalesce(head.revision,0) THEN
            INSERT INTO metadata.dashboard_layouts(tenant_id,dashboard_id,asset_id,owner_id,
                revision,generation,actor_id,edits)
            VALUES (t,d,equipment,principal,expected+1,base.generation,a,edits_in)
            RETURNING * INTO head;
        ELSIF head.revision IS DISTINCT FROM expected+1 OR head.actor_id<>a
           OR head.generation<>base.generation OR head.edits<>edits_in THEN RETURN NULL;
        END IF;
    END IF;
    RETURN jsonb_build_object('layer',layer_name,'revision',head.revision,'generation',base.generation,
        'digest',base.digest,'manifest',doc,'edits',head.edits);
END;
$$;
COMMENT ON FUNCTION metadata.dashboard_layout IS 'Read or append an authorized presentation layer. Writes serialize with assignment changes.';

CREATE OR REPLACE FUNCTION metadata.dashboard_package(t TEXT,d TEXT,a TEXT,cmd JSONB)
RETURNS JSONB LANGUAGE plpgsql AS $$
DECLARE
    op TEXT := cmd->>'action';
    fingerprint TEXT := cmd->>'digest';
    equipment TEXT := cmd->>'asset_id';
BEGIN
    IF op IN ('layout','save_layout') THEN
        RETURN metadata.dashboard_layout(t,d,a,cmd);
    END IF;
    IF op IN ('status','review','publish','export') THEN
        RETURN metadata.dashboard_release(t,d,a,cmd);
    END IF;
    PERFORM metadata.dashboard_authority(t,a,'dashboards.read');
    IF op='approve' THEN
        PERFORM metadata.dashboard_authority(t,a,'dashboards.review');
        INSERT INTO metadata.dashboard_pins(tenant_id,dashboard_id,digest,publisher,reviewer)
        VALUES (t,d,fingerprint,cmd->>'publisher',a) ON CONFLICT DO NOTHING;
        IF NOT EXISTS (SELECT 1 FROM metadata.dashboard_pins WHERE tenant_id=t AND dashboard_id=d
            AND digest=fingerprint AND publisher=cmd->>'publisher' AND reviewer=a) THEN RETURN NULL; END IF;
        RETURN jsonb_build_object('digest',fingerprint);
    END IF;
    PERFORM metadata.dashboard_authority(t,a,'metadata.read');
    IF op IN ('inspect','install') THEN
        PERFORM metadata.dashboard_authority(t,a,'dashboards.install');
    ELSIF op IN ('activate','rollback','retire','preview','library') THEN
        PERFORM metadata.dashboard_authority(t,a,'dashboards.assign');
    ELSIF op IS DISTINCT FROM 'resolve' THEN RETURN NULL;
    END IF;
    IF op IN ('activate','rollback','retire') THEN
        PERFORM 1 FROM metadata.assets WHERE tenant_id=t AND asset_id=equipment FOR NO KEY UPDATE;
    ELSE
        PERFORM 1 FROM metadata.assets WHERE tenant_id=t AND asset_id=equipment;
    END IF;
    IF NOT FOUND THEN RETURN NULL; END IF;
    IF op IN ('inspect','install') THEN RETURN metadata.dashboard_import(t,d,a,cmd); END IF;
    IF op='library' THEN RETURN metadata.dashboard_library(t,d,equipment); END IF;
    RETURN metadata.dashboard_selection(t,d,a,cmd);
END;
$$;
COMMENT ON FUNCTION metadata.dashboard_package IS 'Dashboard lifecycle command. A null result denotes a state conflict.';
