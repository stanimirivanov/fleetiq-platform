CREATE CONSTRAINT TRIGGER refuse_reset
AFTER INSERT ON ingestion.tcp_queue_resets
DEFERRABLE INITIALLY DEFERRED
FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
