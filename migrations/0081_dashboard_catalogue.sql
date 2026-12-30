-- Ordered presentations never change the definition of the bound signals.
CREATE FUNCTION metadata.valid_dashboard_v4(doc JSONB)
RETURNS BOOLEAN LANGUAGE plpgsql IMMUTABLE STRICT AS $$
DECLARE
    base JSONB := doc->'layout';
    presentation JSONB;
    field TEXT;
    bands BIGINT[];
    idx INTEGER := 0;
BEGIN
    IF doc->'schema_version' IS DISTINCT FROM '4'::jsonb
       OR jsonb_typeof(doc->'views') IS DISTINCT FROM 'array'
       OR jsonb_typeof(doc->'alerts') IS DISTINCT FROM 'boolean'
       OR jsonb_typeof(doc->'instructions') IS DISTINCT FROM 'string'
       OR (doc->>'instructions' <> '' AND NOT metadata.is_valid_identifier(doc->>'instructions'))
       OR doc - ARRAY['schema_version','layout','views','instructions','alerts'] <> '{}'::jsonb
       OR (metadata.valid_dashboard_v2(base) OR metadata.valid_dashboard_v3(base)) IS NOT TRUE
    THEN RETURN FALSE; END IF;
    IF jsonb_array_length(doc->'views') <> jsonb_array_length(base->'panels')
    THEN RETURN FALSE; END IF;
    FOR presentation IN SELECT * FROM jsonb_array_elements(doc->'views') LOOP
        IF jsonb_typeof(presentation->'type') IS DISTINCT FROM 'string'
           OR presentation->>'type' NOT IN ('value','time_series','gauge','table','status','timeline')
           OR (presentation->>'type' IN ('gauge','time_series')
               AND base->'panels'->idx->>'kind' IN ('text','boolean'))
        THEN RETURN FALSE; END IF;
        IF presentation->>'type' = 'gauge' THEN
            IF presentation - ARRAY['type','min','warning','critical','max'] <> '{}'::jsonb
            THEN RETURN FALSE; END IF;
            bands := '{}';
            FOREACH field IN ARRAY ARRAY['min','warning','critical','max'] LOOP
                IF jsonb_typeof(presentation->field) IS DISTINCT FROM 'number'
                   OR presentation->>field !~ '^-?[0-9]{1,10}$'
                THEN RETURN FALSE; END IF;
                bands := array_append(bands, (presentation->>field)::BIGINT);
            END LOOP;
            IF NOT (-2147483648 <= bands[1] AND bands[1] < bands[2]
                    AND bands[2] < bands[3] AND bands[3] < bands[4] AND bands[4] <= 2147483647)
            THEN RETURN FALSE; END IF;
        ELSIF presentation - 'type' <> '{}'::jsonb THEN
            RETURN FALSE;
        END IF;
        idx := idx + 1;
    END LOOP;
    RETURN TRUE;
END;
$$;
COMMENT ON FUNCTION metadata.valid_dashboard_v4 IS 'Closed, ordered signal presentations over a responsive layout or template.';

ALTER TABLE metadata.dashboard_revisions
    DROP CONSTRAINT dashboard_revisions_definition_check,
    ADD CONSTRAINT dashboard_revisions_definition_check CHECK (
        metadata.valid_dashboard_v1(definition) OR metadata.valid_dashboard_v2(definition)
        OR metadata.valid_dashboard_v3(definition) OR metadata.valid_dashboard_v4(definition));
