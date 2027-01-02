CREATE TABLE fail_at (target TEXT);
CREATE FUNCTION fail_write() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM fail_at WHERE target = TG_TABLE_NAME) THEN
        RAISE EXCEPTION 'fixture failure';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER reject_copy BEFORE INSERT ON ingestion.tcp_record_copies
    FOR EACH ROW EXECUTE FUNCTION fail_write();
CREATE TRIGGER reject_work BEFORE INSERT ON ingestion.tcp_pending_interpretations
    FOR EACH ROW EXECUTE FUNCTION fail_write();
CREATE TRIGGER reject_revision BEFORE INSERT ON ingestion.tcp_decode_revisions
    FOR EACH ROW EXECUTE FUNCTION fail_write();
CREATE TRIGGER reject_publication BEFORE INSERT ON ingestion.tcp_decode_publications
    FOR EACH ROW EXECUTE FUNCTION fail_write();
