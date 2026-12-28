-- Bounded tenant/device evidence for the FMS pilot. Drain writers before
-- the transactional index builds and publication table lock. No rewrite
-- or timing backfill. Keep history and progress intact on rollback.

-- Separate seeks keep a busy device or another transport from exhausting a
-- sample before the matching evidence is read.
CREATE INDEX ix_canrover_recent_receipts ON ingestion.accepted_messages
    (tenant_id, device_asset_id, received_at_ms DESC, message_id DESC)
    WHERE protocol_package_id = 'canrover.fms' AND protocol_package_version = '1';
CREATE INDEX ix_canrover_recent_quarantine ON ingestion.canrover_quarantine
    (tenant_id, device_asset_id, received_at_ms DESC, delivery_id DESC);
CREATE INDEX ix_canrover_recent_status ON ingestion.canrover_snapshots
    (tenant_id, device_asset_id, evidence_id DESC) WHERE heartbeat_seconds IS NOT NULL;
CREATE INDEX ix_canrover_recent_checks ON ingestion.canrover_sequence_checks
    (tenant_id, device_asset_id, evidence_id DESC, ring);

-- The original publication guard permits only ordinal advances. A legacy
-- row cannot establish enqueue time from event, acquisition or receipt time.
ALTER TABLE ingestion.canrover_publications ADD COLUMN enqueued_at timestamptz;
ALTER TABLE ingestion.canrover_publications ALTER COLUMN enqueued_at SET DEFAULT clock_timestamp();
COMMENT ON COLUMN ingestion.canrover_publications.enqueued_at IS
    'Database cursor creation time. NULL for prior commitments. Includes time before commit.';

-- Append only after successful receipt PUBACK and subscriber settlement.
-- A conflicting copy can earn quarantine despite an accepted first winner.
CREATE TABLE ingestion.canrover_receipt_timings (
    tenant_id text NOT NULL,
    observation_id bigint GENERATED ALWAYS AS IDENTITY,
    device_asset_id text NOT NULL,
    ring text NOT NULL,
    boot bigint NOT NULL,
    ring_sequence bigint NOT NULL,
    message_id text NOT NULL,
    outcome text NOT NULL,
    received_at_ms bigint NOT NULL,
    recovery boolean NOT NULL,
    latency_ms integer NOT NULL,
    CONSTRAINT pk_canrover_receipt_timings PRIMARY KEY (tenant_id, observation_id),
    CONSTRAINT fk_canrover_receipt_timings_outcome FOREIGN KEY (tenant_id, message_id)
        REFERENCES ingestion.canrover_outcomes (tenant_id, message_id) ON DELETE RESTRICT,
    CONSTRAINT ck_canrover_receipt_timing CHECK (
        outcome IN ('accepted', 'quarantined') AND received_at_ms >= 0 AND latency_ms >= 0)
);
COMMENT ON TABLE ingestion.canrover_receipt_timings IS
    'Advisory successful QoS 1 application receipt attempts. No device delivery or custody claim.';
COMMENT ON COLUMN ingestion.canrover_receipt_timings.received_at_ms IS
    'Host arrival of this attempt in nonnegative Unix milliseconds, possibly a retry.';
COMMENT ON COLUMN ingestion.canrover_receipt_timings.latency_ms IS
    'Elapsed monotonic milliseconds from subscriber input to successful receipt PUBACK.';

-- A conflicting or repeated copy has its own arrival and may follow
-- an accepted winner. Timestamp ties for one key share the same position.
CREATE INDEX ix_canrover_quarantine_receipt ON ingestion.canrover_quarantine
    (tenant_id, message_id, device_asset_id, received_at_ms, (topic LIKE '%/recover'))
    WHERE qos = 1 AND message_id IS NOT NULL;

-- Only terminal evidence for this device supplies the public queue position.
CREATE FUNCTION ingestion.guard_canrover_receipt_timing() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.outcome = 'accepted' THEN
        SELECT ring, boot, ring_sequence INTO STRICT NEW.ring, NEW.boot, NEW.ring_sequence
        FROM ingestion.canrover_events
        WHERE tenant_id = NEW.tenant_id AND message_id = NEW.message_id
            AND device_asset_id = NEW.device_asset_id;
    ELSE
        SELECT ring, boot, ring_sequence INTO STRICT NEW.ring, NEW.boot, NEW.ring_sequence
        FROM ingestion.canrover_quarantine
        WHERE tenant_id = NEW.tenant_id AND message_id = NEW.message_id
            AND device_asset_id = NEW.device_asset_id AND received_at_ms = NEW.received_at_ms
            AND qos = 1 AND (topic LIKE '%/recover') = NEW.recovery
        LIMIT 1;
    END IF;
    RETURN NEW;
END;
$$;
COMMENT ON FUNCTION ingestion.guard_canrover_receipt_timing() IS
    'Derive the trusted queue position from the exact tenant, device and terminal evidence.';
-- A retry of a QoS 0 winner may itself have a successful QoS 1 receipt.
CREATE TRIGGER canrover_receipt_timing_guard BEFORE INSERT ON ingestion.canrover_receipt_timings
    FOR EACH ROW EXECUTE FUNCTION ingestion.guard_canrover_receipt_timing();

-- Keep advisory observations independent of per-copy quarantine samples.
CREATE INDEX ix_canrover_latest_receipt ON ingestion.canrover_receipt_timings
    (tenant_id, device_asset_id, observation_id DESC);
-- Timing evidence survives redelivery and consumer recovery.
CREATE TRIGGER canrover_receipt_timings_immutable BEFORE UPDATE OR DELETE
    ON ingestion.canrover_receipt_timings
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
