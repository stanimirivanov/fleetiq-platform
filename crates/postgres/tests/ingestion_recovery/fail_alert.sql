CREATE FUNCTION ingestion.fail_alert() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'synthetic alert failure';
END
$$;
CREATE TRIGGER fail_alert BEFORE INSERT ON ingestion.tcp_quarantine_alerts
    FOR EACH ROW EXECUTE FUNCTION ingestion.fail_alert();
