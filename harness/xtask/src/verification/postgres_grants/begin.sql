BEGIN;
SET LOCAL statement_timeout = '10s';
SET LOCAL lock_timeout = '2s';
DO $$ BEGIN
  IF current_database() <> 'fleetiq_grant_contract_test'
      OR current_setting('server_version_num')::integer / 10000 <> 18 THEN
    RAISE EXCEPTION 'Expected a disposable PostgreSQL 18 grant contract database';
  END IF;
  IF (SELECT count(*) FROM public._sqlx_migrations) <> {count}
      OR EXISTS (
        SELECT 1 FROM (VALUES
          {ledger}
        ) expected(version, checksum)
        LEFT JOIN public._sqlx_migrations actual USING (version)
        WHERE actual.success IS DISTINCT FROM true
           OR encode(actual.checksum, 'hex') IS DISTINCT FROM expected.checksum
      ) THEN
    RAISE EXCEPTION 'Grant contract requires the exact successful migration ledger';
  END IF;
END $$;
REVOKE CONNECT, TEMPORARY ON DATABASE fleetiq_grant_contract_test FROM PUBLIC;
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
REVOKE EXECUTE ON ALL FUNCTIONS IN SCHEMA analytics, history, identity, ingestion, metadata, projection FROM PUBLIC;
