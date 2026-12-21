SET LOCAL ROLE grant_test_serve;
DO $$ DECLARE candidate jsonb; context jsonb;
BEGIN
    EXECUTE $grant_query$SELECT to_jsonb(result) FROM ({context}) result$grant_query$
        INTO STRICT context USING 'grant-contract';
    EXECUTE $grant_query$SELECT to_jsonb(result) FROM ({candidates}) result$grant_query$
        INTO STRICT candidate USING 'grant-contract';
    IF context->>'revision!' IS DISTINCT FROM '1'
       OR candidate->>'id!' IS NULL THEN
        RAISE EXCEPTION 'Restricted serving failed to collect retention preview';
    END IF;
END $$;
RESET ROLE;
ROLLBACK;
\echo 'PostgreSQL runtime grant fixture passed'
