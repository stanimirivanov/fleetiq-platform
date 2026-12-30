-- Portable references are requirements, never foreign keys to tenant equipment.
-- Revalidate immutable drafts in place under an exclusive lock. No backfill.
CREATE FUNCTION metadata.valid_dashboard_type_ref(ref JSONB)
RETURNS BOOLEAN LANGUAGE plpgsql IMMUTABLE STRICT AS $$
BEGIN
    IF jsonb_typeof(ref) <> 'object' OR NOT ref ?& ARRAY['id','version']
       OR ref - ARRAY['id','version'] <> '{}'::jsonb
       OR jsonb_typeof(ref->'id') <> 'string' OR NOT metadata.is_valid_identifier(ref->>'id')
       OR ref->>'id' IN ('.','..') OR jsonb_typeof(ref->'version') <> 'number'
       OR (ref->>'version') !~ '^[1-9][0-9]{0,9}$'
    THEN RETURN FALSE; END IF;
    RETURN (ref->>'version')::BIGINT <= 4294967295;
END;
$$;
COMMENT ON FUNCTION metadata.valid_dashboard_type_ref IS 'Exact type identity and positive version for a dashboard requirement.';

CREATE FUNCTION metadata.valid_dashboard_v3(doc JSONB)
RETURNS BOOLEAN LANGUAGE plpgsql IMMUTABLE STRICT AS $$
DECLARE
    position_ref JSONB;
    seen TEXT[] := '{}';
    anchored BOOLEAN := FALSE;
    panel JSONB;
    panels JSONB := '[]'::jsonb;
BEGIN
    IF doc->'schema_version' IS DISTINCT FROM '3'::jsonb
       OR metadata.valid_dashboard_type_ref(doc->'root_type') IS NOT TRUE
       OR metadata.valid_dashboard_type_ref(doc->'component_type') IS NOT TRUE
       OR jsonb_typeof(doc->'roles') IS DISTINCT FROM 'array'
       OR jsonb_typeof(doc->'panels') IS DISTINCT FROM 'array'
    THEN RETURN FALSE; END IF;
    IF jsonb_array_length(doc->'roles') NOT BETWEEN 1 AND 8
       OR jsonb_array_length(doc->'panels') NOT BETWEEN 1 AND 20
       OR jsonb_array_length(doc->'roles') * jsonb_array_length(doc->'panels') > 80
    THEN RETURN FALSE; END IF;
    FOR position_ref IN SELECT * FROM jsonb_array_elements(doc->'roles') LOOP
        IF jsonb_typeof(position_ref->'required') IS DISTINCT FROM 'boolean'
           OR NOT metadata.valid_dashboard_type_ref(position_ref - 'required')
           OR position_ref->>'id' = ANY(seen)
        THEN RETURN FALSE; END IF;
        seen := array_append(seen, position_ref->>'id');
        anchored := anchored OR (position_ref->>'required')::BOOLEAN;
    END LOOP;
    IF NOT anchored THEN RETURN FALSE; END IF;
    FOR panel IN SELECT * FROM jsonb_array_elements(doc->'panels') LOOP
        IF jsonb_typeof(panel->'required') IS DISTINCT FROM 'boolean'
           OR jsonb_typeof(panel->'kind') IS DISTINCT FROM 'string'
           OR panel->>'kind' NOT IN ('boolean','integer','decimal','text')
           OR jsonb_typeof(panel->'unit') IS DISTINCT FROM 'string'
           OR (panel->>'unit' <> '' AND NOT metadata.is_valid_identifier(panel->>'unit'))
        THEN RETURN FALSE; END IF;
        panels := panels || jsonb_build_array(panel - ARRAY['required','kind','unit']);
    END LOOP;
    RETURN metadata.valid_dashboard_v2((doc - ARRAY['root_type','component_type','roles'])
        || jsonb_build_object('schema_version', 2, 'panels', panels));
END;
$$;
COMMENT ON FUNCTION metadata.valid_dashboard_v3 IS 'One bounded group repeated over distinct versioned roles with typed signals.';

ALTER TABLE metadata.dashboard_revisions
    DROP CONSTRAINT dashboard_revisions_definition_check,
    ADD CONSTRAINT dashboard_revisions_definition_check CHECK (
        metadata.valid_dashboard_v1(definition) OR metadata.valid_dashboard_v2(definition)
        OR metadata.valid_dashboard_v3(definition));
