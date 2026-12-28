-- Order normalisation turns and confirmed sequence losses on one private
-- per-device queue. Writers already hold the same device transaction lock.
-- Drain them before the trigger locks and historical scan. Preserve this
-- cursor and both immutable sources across rollback.

-- One cursor per nonempty turn or loss. Each cursor advances exactly one
-- ordinal for a successful broker acknowledgement. A loss has one ordinal.
CREATE TABLE ingestion.canrover_publications (
    tenant_id text NOT NULL,
    device_asset_id text NOT NULL,
    publication_id bigint GENERATED ALWAYS AS IDENTITY,
    message_id text,
    evidence_id bigint,
    ring text,
    event_start_ms bigint,
    event_ms bigint,
    ordinal integer NOT NULL DEFAULT 0,
    message_count integer NOT NULL,
    CONSTRAINT pk_canrover_publications PRIMARY KEY (tenant_id, publication_id),
    CONSTRAINT uq_canrover_publication_turn UNIQUE (tenant_id, message_id),
    CONSTRAINT uq_canrover_publication_loss UNIQUE (tenant_id, evidence_id, ring),
    CONSTRAINT fk_canrover_publication_turn FOREIGN KEY (tenant_id, message_id)
        REFERENCES ingestion.canrover_normalisations (tenant_id, message_id) ON DELETE RESTRICT,
    CONSTRAINT fk_canrover_publication_loss FOREIGN KEY (tenant_id, evidence_id, ring)
        REFERENCES ingestion.canrover_sequence_checks (tenant_id, evidence_id, ring) ON DELETE RESTRICT,
    CONSTRAINT ck_canrover_publication_source CHECK (
        (message_id IS NOT NULL AND evidence_id IS NULL AND ring IS NULL
            AND event_start_ms IS NULL AND event_ms IS NULL)
        OR (message_id IS NULL AND evidence_id IS NOT NULL AND ring IS NOT NULL
            AND event_start_ms IS NOT NULL AND event_ms IS NOT NULL AND message_count = 1
            AND event_start_ms BETWEEN 1577836800000 AND 4102444800000
            AND event_ms BETWEEN event_start_ms AND 4102444800000)),
    CONSTRAINT ck_canrover_publication_progress CHECK (
        message_count > 0 AND ordinal BETWEEN 0 AND message_count)
);
COMMENT ON TABLE ingestion.canrover_publications IS 'Broker progress only. No application work, device receipts or mutation of the committed outbox.';
COMMENT ON COLUMN ingestion.canrover_publications.ordinal IS 'Next zero-based message. Equality with message_count means all messages received PUBACK.';
COMMENT ON COLUMN ingestion.canrover_publications.event_start_ms IS 'Lower estimate in UTC milliseconds. Use reception within v1 bounds, otherwise the loss reservation instant including backfill.';
COMMENT ON COLUMN ingestion.canrover_publications.event_ms IS 'Stable UTC milliseconds since Unix epoch for data.lost. Other messages use their immutable body.';

-- Only the oldest unfinished work can advance, even during a backlog.
CREATE INDEX ix_canrover_publication_head ON ingestion.canrover_publications
    (tenant_id, device_asset_id, publication_id) WHERE ordinal < message_count;
-- The event clock is part of the FMS deduplication key. Reserve distinct
-- milliseconds on a ring even if host time repeats or regresses.
CREATE UNIQUE INDEX uq_canrover_loss_clock ON ingestion.canrover_publications
    (tenant_id, device_asset_id, ring, event_ms) WHERE ring IS NOT NULL;

-- Derive the device and count from the immutable source for new and
-- historical work. A silent diagnostic or empty check cannot enqueue.
CREATE FUNCTION ingestion.guard_canrover_publication() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'INSERT' AND NEW.ordinal = 0 THEN
        IF NEW.message_id IS NOT NULL THEN
            SELECT e.device_asset_id, n.message_count
            INTO STRICT NEW.device_asset_id, NEW.message_count
            FROM ingestion.canrover_normalisations n
                JOIN ingestion.canrover_events e USING (tenant_id, message_id)
            WHERE n.tenant_id = NEW.tenant_id AND n.message_id = NEW.message_id;
        ELSE
            SELECT s.device_asset_id,
                CASE WHEN s.received_at_ms BETWEEN 1577836800000 AND 4102444800000 THEN s.received_at_ms
                    ELSE floor(extract(epoch FROM statement_timestamp()) * 1000)::bigint END
            INTO STRICT NEW.device_asset_id, NEW.event_start_ms
            FROM ingestion.canrover_snapshots s
                JOIN ingestion.canrover_sequence_checks c USING (tenant_id, evidence_id)
            WHERE s.tenant_id = NEW.tenant_id AND s.evidence_id = NEW.evidence_id
                AND c.ring = NEW.ring AND NOT isempty(c.lost);
            NEW.message_count := 1;
            SELECT greatest(NEW.event_start_ms, max(event_ms) + 1) INTO NEW.event_ms
            FROM ingestion.canrover_publications
            WHERE tenant_id = NEW.tenant_id AND device_asset_id = NEW.device_asset_id
                AND ring = NEW.ring;
        END IF;
        RETURN NEW;
    ELSIF TG_OP = 'UPDATE' AND NEW.ordinal = OLD.ordinal + 1
        AND (to_jsonb(NEW) - 'ordinal') = (to_jsonb(OLD) - 'ordinal')
        AND NOT EXISTS (
            SELECT 1 FROM ingestion.canrover_publications
            WHERE tenant_id = OLD.tenant_id AND device_asset_id = OLD.device_asset_id
                AND ordinal < message_count AND publication_id < OLD.publication_id
        ) THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'Invalid CANRover publication progress' USING ERRCODE = '23514';
END;
$$;
COMMENT ON FUNCTION ingestion.guard_canrover_publication() IS 'Bind work to its original device. Allow only the next acknowledgement at the head.';
CREATE TRIGGER canrover_publication_guard BEFORE INSERT OR UPDATE OR DELETE ON ingestion.canrover_publications
    FOR EACH ROW EXECUTE FUNCTION ingestion.guard_canrover_publication();

-- Enqueue in the same commit as the immutable turn or loss decision.
CREATE FUNCTION ingestion.enqueue_canrover_publication() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME = 'canrover_normalisations' THEN
        INSERT INTO ingestion.canrover_publications (tenant_id, message_id)
        VALUES (NEW.tenant_id, NEW.message_id);
    ELSE
        INSERT INTO ingestion.canrover_publications (tenant_id, evidence_id, ring)
        VALUES (NEW.tenant_id, NEW.evidence_id, NEW.ring);
    END IF;
    RETURN NULL;
END;
$$;
COMMENT ON FUNCTION ingestion.enqueue_canrover_publication() IS 'Allocate publication order under the subscriber device lock.';
CREATE TRIGGER canrover_turn_publication AFTER INSERT ON ingestion.canrover_normalisations
    FOR EACH ROW WHEN (NEW.message_count > 0) EXECUTE FUNCTION ingestion.enqueue_canrover_publication();
CREATE TRIGGER canrover_loss_publication AFTER INSERT ON ingestion.canrover_sequence_checks
    FOR EACH ROW WHEN (NOT isempty(NEW.lost)) EXECUTE FUNCTION ingestion.enqueue_canrover_publication();

-- No shared order existed before this migration. Preserve each original
-- stream in order, first the older loss handoff, then all outbox turns.
INSERT INTO ingestion.canrover_publications (tenant_id, evidence_id, ring)
SELECT tenant_id, evidence_id, ring FROM ingestion.canrover_sequence_checks
WHERE NOT isempty(lost)
ORDER BY evidence_id, ring;
INSERT INTO ingestion.canrover_publications (tenant_id, message_id)
SELECT tenant_id, message_id FROM ingestion.canrover_normalisations
WHERE message_count > 0
ORDER BY turn_id;
