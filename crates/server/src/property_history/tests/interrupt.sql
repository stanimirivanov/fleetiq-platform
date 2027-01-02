-- Fail at commit after observation, semantic queue and progress writes.
CREATE FUNCTION interrupt_projection() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'fixture abort at commit';
END;
$$;
CREATE CONSTRAINT TRIGGER interrupt_projection AFTER INSERT ON ingestion.tcp_signal_projections
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION interrupt_projection();
