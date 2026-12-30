-- Tenant-owned dashboard documents. Expand both closed action lists without
-- granting rights to any actor. ALTER takes exclusive locks and checks existing
-- grants and audit rows. Schedule for the size of those two tables.
ALTER TABLE identity.tenant_action_grants DROP CONSTRAINT ck_tenant_action_grants_action;
ALTER TABLE identity.tenant_action_grants ADD CONSTRAINT ck_tenant_action_grants_action
    CHECK (action IN ('metadata.read','metadata.manage','access.manage','protocol.manage','telemetry.read','analytics.manage','alerts.read','alerts.manage','alerts.acknowledge','operations.read','operations.manage','dashboards.read','dashboards.create','dashboards.edit','dashboards.review','dashboards.publish','dashboards.distribute','dashboards.install','dashboards.assign'));
ALTER TABLE identity.tenant_access_changes DROP CONSTRAINT ck_tenant_access_changes_action;
ALTER TABLE identity.tenant_access_changes ADD CONSTRAINT ck_tenant_access_changes_action
    CHECK (action IN ('metadata.read','metadata.manage','access.manage','protocol.manage','telemetry.read','analytics.manage','alerts.read','alerts.manage','alerts.acknowledge','operations.read','operations.manage','dashboards.read','dashboards.create','dashboards.edit','dashboards.review','dashboards.publish','dashboards.distribute','dashboards.install','dashboards.assign'));

-- The offline file is exactly the UTF-8 bytes of this public projection.
-- Approval evidence and customer data have no slots in this format.
CREATE FUNCTION metadata.portable_dashboard(doc JSONB)
RETURNS BOOLEAN LANGUAGE sql IMMUTABLE STRICT AS $$
    SELECT (metadata.valid_dashboard_v3(doc) OR
        (metadata.valid_dashboard_v4(doc) AND doc->'layout'->'schema_version' = '3'::jsonb)) IS TRUE
        AND coalesce(doc->'layout',doc)->'panels' @> '[{"required":true}]'::jsonb
$$;
COMMENT ON FUNCTION metadata.portable_dashboard IS 'Only a typed template or its catalogue can cross installations.';

CREATE TABLE metadata.dashboard_reviews (
    tenant_id TEXT NOT NULL,
    dashboard_id TEXT NOT NULL,
    revision BIGINT NOT NULL,
    publisher TEXT NOT NULL CHECK (publisher ~ '^[a-z][a-z0-9-]{0,62}$'),
    note TEXT NOT NULL CHECK (metadata.is_valid_identifier(note)),
    payload TEXT NOT NULL CHECK (octet_length(payload) BETWEEN 1 AND 60000),
    reviewer TEXT NOT NULL REFERENCES identity.actors(actor_id),
    reviewed_at_ms BIGINT NOT NULL DEFAULT floor(extract(epoch FROM clock_timestamp()) * 1000)::BIGINT,
    PRIMARY KEY (tenant_id,dashboard_id,revision),
    FOREIGN KEY (tenant_id,dashboard_id,revision)
        REFERENCES metadata.dashboard_revisions(tenant_id,dashboard_id,revision)
);
COMMENT ON TABLE metadata.dashboard_reviews IS 'Approval of exact immutable draft, public publisher name and local change description by a second actor.';

CREATE TABLE metadata.dashboard_publications (
    tenant_id TEXT NOT NULL,
    dashboard_id TEXT NOT NULL,
    revision BIGINT NOT NULL,
    published_by TEXT NOT NULL REFERENCES identity.actors(actor_id),
    published_at_ms BIGINT NOT NULL DEFAULT floor(extract(epoch FROM clock_timestamp()) * 1000)::BIGINT,
    PRIMARY KEY (tenant_id,dashboard_id,revision),
    FOREIGN KEY (tenant_id,dashboard_id,revision)
        REFERENCES metadata.dashboard_reviews(tenant_id,dashboard_id,revision)
);
COMMENT ON TABLE metadata.dashboard_publications IS 'Immutable release of an independently approved revision. No activation is implied.';

CREATE FUNCTION metadata.dashboard_authority(t TEXT, a TEXT, permission TEXT)
RETURNS VOID LANGUAGE plpgsql AS $$
BEGIN
    PERFORM 1 FROM identity.tenant_action_grants g JOIN identity.actors actor USING(actor_id)
        JOIN metadata.tenants tenant USING(tenant_id)
        WHERE g.tenant_id=t AND g.actor_id=a AND actor.is_active AND tenant.is_active
          AND g.action=permission
        FOR SHARE OF g, actor, tenant;
    IF NOT FOUND THEN RAISE EXCEPTION 'Dashboard authority unavailable' USING ERRCODE='42501'; END IF;
END;
$$;
COMMENT ON FUNCTION metadata.dashboard_authority IS 'Recheck each current grant under lock through the end of the command.';

CREATE FUNCTION metadata.dashboard_release(t TEXT,d TEXT,a TEXT,cmd JSONB)
RETURNS JSONB LANGUAGE plpgsql AS $$
DECLARE
    op TEXT := cmd->>'action';
    r BIGINT := (cmd->>'revision')::BIGINT;
    draft metadata.dashboard_revisions;
    approval metadata.dashboard_reviews;
    publication metadata.dashboard_publications;
    payload TEXT;
    fingerprint TEXT;
BEGIN
    PERFORM metadata.dashboard_authority(t,a,'dashboards.read');
    IF op <> 'status' THEN
        PERFORM metadata.dashboard_authority(t,a,'dashboards.' || CASE WHEN op='export' THEN 'distribute' ELSE op END);
    END IF;
    SELECT * INTO draft FROM metadata.dashboard_revisions
        WHERE tenant_id=t AND dashboard_id=d AND revision=r;
    IF NOT FOUND OR NOT metadata.portable_dashboard(draft.definition) THEN RETURN NULL; END IF;
    IF op='review' THEN
        IF draft.actor_id=a THEN RETURN NULL; END IF;
        INSERT INTO metadata.dashboard_reviews(tenant_id,dashboard_id,revision,publisher,note,reviewer,payload)
        VALUES (t,d,r,cmd->>'publisher',cmd->>'note',a,jsonb_build_object('format',1,
            'publisher',cmd->>'publisher','dashboard_id',d,'revision',r,'definition',draft.definition)::text) ON CONFLICT DO NOTHING;
    END IF;
    SELECT * INTO approval FROM metadata.dashboard_reviews
        WHERE tenant_id=t AND dashboard_id=d AND revision=r;
    IF FOUND THEN
        IF op='review' AND (approval.reviewer<>a OR approval.publisher<>cmd->>'publisher'
            OR approval.note<>cmd->>'note') THEN RETURN NULL; END IF;
        payload := approval.payload;
        fingerprint := encode(sha256(convert_to(payload,'UTF8')),'hex');
    ELSIF op <> 'status' THEN RETURN NULL;
    END IF;
    IF op='publish' THEN
        IF fingerprint IS DISTINCT FROM cmd->>'digest' THEN RETURN NULL; END IF;
        INSERT INTO metadata.dashboard_publications(tenant_id,dashboard_id,revision,published_by)
        VALUES (t,d,r,a) ON CONFLICT DO NOTHING;
    END IF;
    SELECT * INTO publication FROM metadata.dashboard_publications
        WHERE tenant_id=t AND dashboard_id=d AND revision=r;
    IF op='publish' AND publication.published_by IS DISTINCT FROM a THEN RETURN NULL; END IF;
    IF op='export' THEN
        IF publication.revision IS NULL THEN RETURN NULL; END IF;
        RETURN jsonb_build_object('file',payload,'digest',fingerprint,'publisher',approval.publisher);
    END IF;
    RETURN jsonb_build_object('revision',r,'author',draft.actor_id,'created_at_ms',draft.recorded_at_ms,
        'reviewer',approval.reviewer,'reviewed_at_ms',approval.reviewed_at_ms,'publisher',approval.publisher,
        'note',approval.note,'digest',fingerprint,'published_by',publication.published_by,
        'published_at_ms',publication.published_at_ms);
END;
$$;
COMMENT ON FUNCTION metadata.dashboard_release IS 'Read status, review, publish or export one portable dashboard revision under exact tenant grants.';

CREATE TABLE metadata.dashboard_pins (
    tenant_id TEXT NOT NULL REFERENCES metadata.tenants(tenant_id),
    dashboard_id TEXT NOT NULL CHECK (metadata.is_valid_identifier(dashboard_id)),
    digest TEXT NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
    publisher TEXT NOT NULL CHECK (publisher ~ '^[a-z][a-z0-9-]{0,62}$'),
    reviewer TEXT NOT NULL REFERENCES identity.actors(actor_id),
    reviewed_at_ms BIGINT NOT NULL DEFAULT floor(extract(epoch FROM clock_timestamp()) * 1000)::BIGINT,
    PRIMARY KEY (tenant_id,dashboard_id,digest)
);
COMMENT ON TABLE metadata.dashboard_pins IS 'Customer approval of an independently authenticated publisher and exact file fingerprint.';

CREATE TABLE metadata.dashboard_installs (
    tenant_id TEXT NOT NULL,
    dashboard_id TEXT NOT NULL,
    digest TEXT NOT NULL,
    publisher TEXT NOT NULL,
    revision BIGINT NOT NULL CHECK (revision BETWEEN 1 AND 4294967295),
    manifest JSONB NOT NULL CHECK (metadata.portable_dashboard(manifest->'definition') IS TRUE),
    installer TEXT NOT NULL REFERENCES identity.actors(actor_id),
    installed_at_ms BIGINT NOT NULL DEFAULT floor(extract(epoch FROM clock_timestamp()) * 1000)::BIGINT,
    PRIMARY KEY (tenant_id,dashboard_id,digest),
    UNIQUE (tenant_id,dashboard_id,publisher,revision),
    FOREIGN KEY (tenant_id,dashboard_id,digest)
        REFERENCES metadata.dashboard_pins(tenant_id,dashboard_id,digest)
);
COMMENT ON TABLE metadata.dashboard_installs IS 'One locally installed definition per publisher and revision. Installation alone grants no assignment.';

CREATE TABLE metadata.dashboard_assignments (
    tenant_id TEXT NOT NULL,
    dashboard_id TEXT NOT NULL CHECK (metadata.is_valid_identifier(dashboard_id)),
    asset_id TEXT NOT NULL,
    generation BIGINT NOT NULL CHECK (generation BETWEEN 1 AND 4294967295),
    previous BIGINT GENERATED ALWAYS AS (nullif(generation-1,0)) STORED,
    action TEXT NOT NULL CHECK (action IN ('activate','rollback','retire')),
    digest TEXT,
    actor_id TEXT NOT NULL REFERENCES identity.actors(actor_id),
    recorded_at_ms BIGINT NOT NULL DEFAULT floor(extract(epoch FROM clock_timestamp()) * 1000)::BIGINT,
    PRIMARY KEY (tenant_id,dashboard_id,asset_id,generation),
    CHECK ((action='retire') = (digest IS NULL)),
    FOREIGN KEY (tenant_id,asset_id) REFERENCES metadata.assets(tenant_id,asset_id),
    FOREIGN KEY (tenant_id,dashboard_id,digest)
        REFERENCES metadata.dashboard_installs(tenant_id,dashboard_id,digest),
    FOREIGN KEY (tenant_id,dashboard_id,asset_id,previous)
        REFERENCES metadata.dashboard_assignments(tenant_id,dashboard_id,asset_id,generation)
);
COMMENT ON TABLE metadata.dashboard_assignments IS 'Consecutive equipment selections for authorized tenant readers, including tombstones.';

CREATE TRIGGER dashboard_immutable BEFORE UPDATE OR DELETE ON metadata.dashboard_reviews
    FOR EACH ROW EXECUTE FUNCTION metadata.reject_dashboard_change();
CREATE TRIGGER dashboard_immutable BEFORE UPDATE OR DELETE ON metadata.dashboard_publications
    FOR EACH ROW EXECUTE FUNCTION metadata.reject_dashboard_change();
CREATE TRIGGER dashboard_immutable BEFORE UPDATE OR DELETE ON metadata.dashboard_pins
    FOR EACH ROW EXECUTE FUNCTION metadata.reject_dashboard_change();
CREATE TRIGGER dashboard_immutable BEFORE UPDATE OR DELETE ON metadata.dashboard_installs
    FOR EACH ROW EXECUTE FUNCTION metadata.reject_dashboard_change();
CREATE TRIGGER dashboard_immutable BEFORE UPDATE OR DELETE ON metadata.dashboard_assignments
    FOR EACH ROW EXECUTE FUNCTION metadata.reject_dashboard_change();

-- Inspect only local metadata at a single effective and known point. No
-- ingestion, observation or history privileges participate in this query.
CREATE FUNCTION metadata.dashboard_compatibility(t TEXT,root_id TEXT,doc JSONB)
RETURNS TEXT LANGUAGE sql STABLE STRICT AS $$
WITH requirements AS (
    SELECT coalesce(doc->'layout',doc) AS layout,
           floor(extract(epoch FROM statement_timestamp()) * 1000)::BIGINT AS at_ms
), positions AS (
    SELECT r, layout, at_ms, hit.*, count(*) OVER (PARTITION BY hit.component) AS uses
    FROM requirements CROSS JOIN LATERAL jsonb_array_elements(layout->'roles') r
    CROSS JOIN LATERAL (
        SELECT count(*) AS hits, min(e.target_asset_id) AS component, min(e.relationship_type_version) AS version
        FROM metadata.asset_relationships h
        JOIN metadata.asset_relationship_revisions e USING (tenant_id,relationship_id)
        WHERE h.tenant_id=t AND e.revision=h.latest_revision AND e.source_asset_id=root_id
          AND e.relationship_type_id=r->>'id'
          AND e.effective_start_ms<=at_ms AND (e.effective_end_ms IS NULL OR e.effective_end_ms>at_ms)
    ) hit
), problems AS (
    SELECT 1 AS priority, 'Root type or version mismatch' AS reason FROM requirements
    WHERE NOT EXISTS (SELECT 1 FROM metadata.assets WHERE tenant_id=t AND asset_id=root_id
        AND type_id=layout->'root_type'->>'id' AND type_version=(layout->'root_type'->>'version')::BIGINT)
    UNION ALL
    SELECT 2, CASE
        WHEN hits=0 AND (r->>'required')::BOOLEAN THEN 'Required position absent'
        WHEN hits=0 THEN NULL
        WHEN hits>1 THEN 'Ambiguous position'
        WHEN version<>(r->>'version')::BIGINT THEN 'Role version mismatch'
        WHEN component=root_id OR uses>1 THEN 'Cyclic or repeated component'
        WHEN NOT EXISTS (SELECT 1 FROM metadata.assets WHERE tenant_id=t AND asset_id=component
            AND type_id=layout->'component_type'->>'id' AND type_version=(layout->'component_type'->>'version')::BIGINT)
            THEN 'Component type or version mismatch'
        END FROM positions
    UNION ALL
    SELECT 3, CASE
        WHEN prop.property_id IS NULL THEN 'Unknown property version'
        WHEN prop.value_kind<>p->>'kind' OR coalesce(prop.canonical_unit,'')<>p->>'unit' THEN 'Kind or unit mismatch'
        WHEN NOT coalesce(supported.exact_match,FALSE) AND supported.total>0 THEN 'Property version mismatch'
        WHEN bindings.total>1 THEN 'Ambiguous signal binding'
        WHEN bindings.total=1 AND NOT bindings.exact_match THEN 'Binding version mismatch'
        WHEN bindings.total=1 AND supported.total=0 THEN 'Unsupported binding'
        WHEN bindings.total=0 AND (p->>'required')::BOOLEAN THEN 'Required sensor absent'
        END
    FROM positions CROSS JOIN LATERAL jsonb_array_elements(layout->'panels') p
    LEFT JOIN metadata.property_definitions prop ON prop.tenant_id=t
        AND prop.property_id=p->>'property_id' AND prop.version=(p->>'version')::BIGINT
    CROSS JOIN LATERAL (
        SELECT count(*) AS total, bool_or(ap.property_version=prop.version) AS exact_match
        FROM metadata.asset_type_properties ap WHERE ap.tenant_id=t AND ap.property_id=prop.property_id
            AND ap.type_id=layout->'component_type'->>'id' AND ap.type_version=(layout->'component_type'->>'version')::BIGINT
    ) supported
    CROSS JOIN LATERAL (
        SELECT count(*) AS total, bool_or(b.target_property_version=prop.version) AS exact_match
        FROM metadata.signal_bindings h JOIN metadata.signal_binding_revisions b USING (tenant_id,binding_id)
        WHERE h.tenant_id=t AND b.revision=h.latest_revision AND b.target_asset_id=component
          AND b.target_property_id=prop.property_id
          AND b.effective_start_ms<=at_ms AND (b.effective_end_ms IS NULL OR b.effective_end_ms>at_ms)
    ) bindings
    WHERE hits=1
)
SELECT coalesce((SELECT reason FROM problems WHERE reason IS NOT NULL ORDER BY priority,reason LIMIT 1),'')
$$;
COMMENT ON FUNCTION metadata.dashboard_compatibility IS 'First local blocker for the selected equipment at command time. Empty means compatible.';

CREATE FUNCTION metadata.dashboard_import(t TEXT,d TEXT,a TEXT,cmd JSONB)
RETURNS JSONB LANGUAGE plpgsql AS $$
DECLARE
    payload TEXT := cmd->>'file';
    fingerprint TEXT := encode(sha256(convert_to(payload,'UTF8')),'hex');
    doc JSONB;
    problem TEXT;
    pin metadata.dashboard_pins;
BEGIN
    SELECT * INTO pin FROM metadata.dashboard_pins
        WHERE tenant_id=t AND dashboard_id=d AND digest=fingerprint;
    IF NOT FOUND OR pin.reviewer=a THEN RETURN NULL; END IF;
    doc := payload::jsonb;
    IF doc::text<>payload OR doc->>'dashboard_id'<>d OR doc->>'publisher'<>pin.publisher
        OR NOT metadata.portable_dashboard(doc->'definition') THEN RETURN NULL; END IF;
    problem := metadata.dashboard_compatibility(t,cmd->>'asset_id',doc->'definition');
    IF cmd->>'action'='install' THEN
        IF problem<>'' THEN RETURN NULL; END IF;
        INSERT INTO metadata.dashboard_installs(tenant_id,dashboard_id,digest,publisher,revision,manifest,installer)
        VALUES (t,d,fingerprint,pin.publisher,(doc->>'revision')::BIGINT,doc,a) ON CONFLICT DO NOTHING;
        IF NOT EXISTS (SELECT 1 FROM metadata.dashboard_installs WHERE tenant_id=t AND dashboard_id=d
            AND digest=fingerprint AND installer=a) THEN RETURN NULL; END IF;
    END IF;
    RETURN jsonb_build_object('digest',fingerprint,'manifest',doc,'reason',problem);
END;
$$;
COMMENT ON FUNCTION metadata.dashboard_import IS 'Compare exact bytes to a separate local approval before preview or inert installation.';

CREATE FUNCTION metadata.dashboard_library(t TEXT,d TEXT,equipment TEXT)
RETURNS JSONB LANGUAGE sql STABLE AS $$
    SELECT jsonb_build_object('installed',coalesce((
        SELECT jsonb_agg(i ORDER BY installed_at_ms DESC,digest) FROM (
            SELECT digest,publisher,revision,installer,installed_at_ms FROM metadata.dashboard_installs
            WHERE tenant_id=t AND dashboard_id=d ORDER BY installed_at_ms DESC,digest LIMIT 20
        ) i),'[]'::jsonb),
        'history',coalesce((
        SELECT jsonb_agg(h ORDER BY generation DESC) FROM (
            SELECT generation,action,digest,actor_id,recorded_at_ms FROM metadata.dashboard_assignments
            WHERE tenant_id=t AND dashboard_id=d AND asset_id=equipment ORDER BY generation DESC LIMIT 20
        ) h),'[]'::jsonb))
$$;
COMMENT ON FUNCTION metadata.dashboard_library IS 'Recent installations in this tenant and assignment evidence on one asset.';

CREATE FUNCTION metadata.dashboard_selection(t TEXT,d TEXT,a TEXT,cmd JSONB)
RETURNS JSONB LANGUAGE plpgsql AS $$
DECLARE
    equipment TEXT := cmd->>'asset_id';
    expected BIGINT := (cmd->>'generation')::BIGINT;
    op TEXT := cmd->>'action';
    fingerprint TEXT := cmd->>'digest';
    last_row metadata.dashboard_assignments;
    doc JSONB;
    problem TEXT;
BEGIN
    SELECT * INTO last_row FROM metadata.dashboard_assignments
        WHERE tenant_id=t AND dashboard_id=d AND asset_id=equipment
          AND (op<>'resolve' OR expected=0 OR generation=expected)
        ORDER BY generation DESC LIMIT 1;
    IF op='resolve' THEN
        IF NOT FOUND AND expected>0 THEN RETURN NULL; END IF;
        expected := coalesce(last_row.generation,0);
        fingerprint := last_row.digest;
    END IF;
    IF fingerprint IS NOT NULL THEN
        SELECT manifest INTO doc FROM metadata.dashboard_installs
            WHERE tenant_id=t AND dashboard_id=d AND digest=fingerprint;
        IF NOT FOUND THEN RETURN NULL; END IF;
    END IF;
    IF op<>'resolve' THEN
        problem := metadata.dashboard_compatibility(t,equipment,doc->'definition');
        IF op='preview' THEN
            RETURN jsonb_build_object('digest',fingerprint,'manifest',doc,'reason',problem);
        END IF;
        IF expected=coalesce(last_row.generation,0) THEN
            IF problem<>'' OR fingerprint IS NOT DISTINCT FROM last_row.digest OR expected=4294967295 THEN RETURN NULL; END IF;
            IF op='rollback' AND NOT EXISTS (SELECT 1 FROM metadata.dashboard_assignments
                WHERE tenant_id=t AND dashboard_id=d AND asset_id=equipment AND digest=fingerprint)
                THEN RETURN NULL; END IF;
            INSERT INTO metadata.dashboard_assignments(tenant_id,dashboard_id,asset_id,generation,action,digest,actor_id)
            VALUES (t,d,equipment,expected+1,op,fingerprint,a);
        ELSIF last_row.generation IS DISTINCT FROM expected+1 OR last_row.action<>op OR last_row.actor_id<>a
            OR last_row.digest IS DISTINCT FROM fingerprint THEN RETURN NULL;
        END IF;
        expected := expected+1;
    END IF;
    RETURN jsonb_build_object('generation',expected,'digest',fingerprint,'manifest',doc);
END;
$$;
COMMENT ON FUNCTION metadata.dashboard_selection IS 'Resolve a historical selection or append an explicitly requested compatible change under the asset lock.';

CREATE FUNCTION metadata.dashboard_package(t TEXT,d TEXT,a TEXT,cmd JSONB)
RETURNS JSONB LANGUAGE plpgsql AS $$
DECLARE
    op TEXT := cmd->>'action';
    fingerprint TEXT := cmd->>'digest';
    equipment TEXT := cmd->>'asset_id';
BEGIN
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
