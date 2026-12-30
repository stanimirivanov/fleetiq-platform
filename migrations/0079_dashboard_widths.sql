-- Permit explicit responsive widths on new revisions. No tenant keys, grants,
-- history or defaults change. Validation takes an exclusive table lock and
-- scans the existing revisions once. No rewrite or backfill is required.
CREATE FUNCTION metadata.valid_dashboard_v2(doc JSONB)
RETURNS BOOLEAN LANGUAGE plpgsql IMMUTABLE STRICT AS $$
DECLARE
    panel JSONB;
    panels JSONB := '[]'::jsonb;
BEGIN
    IF doc->'schema_version' IS DISTINCT FROM '2'::jsonb
       OR jsonb_typeof(doc->'panels') IS DISTINCT FROM 'array'
    THEN RETURN FALSE; END IF;
    IF jsonb_array_length(doc->'panels') NOT BETWEEN 1 AND 20 THEN RETURN FALSE; END IF;
    FOR panel IN SELECT * FROM jsonb_array_elements(doc->'panels') LOOP
        IF jsonb_typeof(panel) <> 'object' OR NOT panel ? 'width'
           OR panel->'width' NOT IN ('"standard"'::jsonb, '"wide"'::jsonb)
        THEN RETURN FALSE; END IF;
        panels := panels || jsonb_build_array(panel - 'width');
    END LOOP;
    -- The remaining fields have exactly the original closed shape and bounds.
    RETURN metadata.valid_dashboard_v1(doc || jsonb_build_object('schema_version', 1, 'panels', panels));
END;
$$;
COMMENT ON FUNCTION metadata.valid_dashboard_v2 IS 'Ordered single-value panels with explicit responsive widths. No implicit upgrade of stored drafts.';

ALTER TABLE metadata.dashboard_revisions
    DROP CONSTRAINT dashboard_revisions_definition_check,
    ADD CONSTRAINT dashboard_revisions_definition_check
        CHECK (metadata.valid_dashboard_v1(definition) OR metadata.valid_dashboard_v2(definition));
