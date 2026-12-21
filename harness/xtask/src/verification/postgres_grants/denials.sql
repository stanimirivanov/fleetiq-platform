SET LOCAL ROLE {role};
DO $$ BEGIN
  IF (SELECT count(*) FROM public._sqlx_migrations WHERE success) <> {count} THEN
    RAISE EXCEPTION 'Runtime identity cannot read the complete ledger';
  END IF;
  IF pg_has_role(current_user, session_user, 'MEMBER')
      OR has_database_privilege(current_user, current_database(), 'TEMP') THEN
    RAISE EXCEPTION 'Runtime identity inherited owner access or a temporary schema';
  END IF;
  BEGIN UPDATE public._sqlx_migrations SET success = false;
    RAISE EXCEPTION 'Runtime identity can mutate migration history';
  EXCEPTION WHEN insufficient_privilege THEN NULL; END;
  BEGIN CREATE TABLE public.grant_test_unexpected (id integer);
    RAISE EXCEPTION 'Runtime identity can create a table';
  EXCEPTION WHEN insufficient_privilege THEN NULL; END;
  BEGIN ALTER TABLE metadata.tenants ADD COLUMN grant_test_unexpected integer;
    RAISE EXCEPTION 'Runtime identity can alter product schema';
  EXCEPTION WHEN insufficient_privilege THEN NULL; END;
END $$;
RESET ROLE;
