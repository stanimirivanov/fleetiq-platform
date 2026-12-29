-- Keep one row per actual claim for the retained lifetime of its replay input.
-- No backfill: the previous generation counter includes recovery fences.
CREATE TABLE ingestion.replay_attempts (
    tenant_id TEXT NOT NULL,
    message_id TEXT NOT NULL,
    generation BIGINT NOT NULL CHECK (generation > 0),
    claimed_at_ms BIGINT NOT NULL,
    closed_at_ms BIGINT,
    outcome TEXT CHECK (outcome IN ('completed', 'poisoned')),
    worker_elapsed_us BIGINT CHECK (worker_elapsed_us >= 0),
    PRIMARY KEY (tenant_id, message_id, generation),
    FOREIGN KEY (tenant_id, message_id)
        REFERENCES ingestion.replay_work (tenant_id, message_id) ON DELETE RESTRICT,
    CHECK ((closed_at_ms IS NULL) = (outcome IS NULL)),
    CHECK (worker_elapsed_us IS NULL OR closed_at_ms IS NOT NULL)
);
COMMENT ON TABLE ingestion.replay_attempts IS 'Actual fenced replay claims. Keep with replay_work, including unclosed attempts. Never infer a close from expiry or recovery.';
COMMENT ON COLUMN ingestion.replay_attempts.claimed_at_ms IS 'PostgreSQL clock_timestamp(), Unix milliseconds at claim.';
COMMENT ON COLUMN ingestion.replay_attempts.closed_at_ms IS 'PostgreSQL clock_timestamp(), Unix milliseconds at fenced settlement. A backwards wall clock supplies no duration.';
COMMENT ON COLUMN ingestion.replay_attempts.worker_elapsed_us IS 'Same-process monotonic Instant around executor call, truncated to microseconds. NULL when unmeasured.';

CREATE FUNCTION ingestion.guard_replay_attempt() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' OR OLD.outcome IS NOT NULL OR NEW.outcome IS NULL
       OR ROW(NEW.tenant_id, NEW.message_id, NEW.generation, NEW.claimed_at_ms)
          IS DISTINCT FROM ROW(OLD.tenant_id, OLD.message_id, OLD.generation, OLD.claimed_at_ms)
    THEN RAISE EXCEPTION 'Replay claim and settlement evidence is immutable' USING ERRCODE='55000';
    END IF;
    RETURN NEW;
END; $$;
CREATE TRIGGER replay_attempt_guard BEFORE UPDATE OR DELETE ON ingestion.replay_attempts
    FOR EACH ROW EXECUTE FUNCTION ingestion.guard_replay_attempt();
