-- Immutable tenant-owned CANRover delivery evidence and pending operator
-- alerts. Drain writers before adding the reverse FK and scanning boot keys.
-- No raw history rewrite. Preserve all three tables on rollback.

-- One queue item per damaged or conflicting arrival, even on redelivery.
-- A NULL message_id means there is no terminal outcome for this copy.
CREATE TABLE ingestion.canrover_quarantine (
    tenant_id text NOT NULL,
    delivery_id bigint GENERATED ALWAYS AS IDENTITY,
    device_asset_id text NOT NULL,
    channel_id text NOT NULL,
    route_revision bigint NOT NULL,
    authority text NOT NULL,
    org text NOT NULL,
    did text NOT NULL,
    topic text NOT NULL,
    received_at_ms bigint NOT NULL,
    payload bytea NOT NULL,
    reason text NOT NULL,
    boot bigint,
    ring_sequence bigint,
    stable_bytes bytea,
    digest bytea GENERATED ALWAYS AS (substring(sha256(stable_bytes) FROM 1 FOR 16)) STORED,
    message_id text,
    first_message_id text GENERATED ALWAYS AS
        (CASE WHEN reason = 'invalid_boot' THEN message_id END) STORED,
    CONSTRAINT pk_canrover_quarantine PRIMARY KEY (tenant_id, delivery_id),
    CONSTRAINT uq_canrover_quarantine_first UNIQUE (tenant_id, first_message_id),
    CONSTRAINT fk_canrover_quarantine_route FOREIGN KEY (tenant_id, device_asset_id, channel_id, route_revision)
        REFERENCES ingestion.protocol_route_revisions (tenant_id, device_asset_id, channel_id, revision)
        ON DELETE RESTRICT,
    CONSTRAINT ck_canrover_quarantine_scope CHECK (
        metadata.is_valid_identifier(authority)
        AND org COLLATE "C" ~ '^[a-z0-9-]{2,16}$'
        AND did COLLATE "C" ~ '^[A-Z0-9][A-Z0-9-]{2,31}$'
        AND topic = 'fms/v1/' || org || '/dev/' || did || '/evt'
        AND received_at_ms >= 0 AND octet_length(payload) <= 16384
        AND (stable_bytes IS NULL OR octet_length(stable_bytes) BETWEEN 1 AND octet_length(payload))
        AND (boot IS NULL OR boot BETWEEN 1 AND 4294967295)
        AND (ring_sequence IS NULL OR ring_sequence BETWEEN 0 AND 4294967295)),
    CONSTRAINT ck_canrover_quarantine_disposition CHECK (
        (reason IN ('malformed', 'version', 'identity', 'publication') AND message_id IS NULL)
        OR (reason IN ('invalid_boot', 'repeat', 'conflict') AND message_id IS NOT NULL
            AND boot IS NOT NULL AND ring_sequence IS NOT NULL AND stable_bytes IS NOT NULL)),
    -- Terminal copies must name the same tenant-scoped ring E key as 0062.
    CONSTRAINT ck_canrover_quarantine_id CHECK (
        message_id IS NULL OR message_id = 'canrover.v1.' || encode(sha256(
            convert_to('fleetiq/canrover/record/v1', 'UTF8') || decode('00', 'hex')
            || int4send(octet_length(convert_to(tenant_id, 'UTF8'))) || convert_to(tenant_id, 'UTF8')
            || int4send(octet_length(convert_to(device_asset_id, 'UTF8'))) || convert_to(device_asset_id, 'UTF8')
            || int4send(octet_length(org)) || convert_to(org, 'UTF8')
            || int4send(octet_length(did)) || convert_to(did, 'UTF8')
            || convert_to('e', 'UTF8') || substring(int8send(boot) FROM 5)
            || substring(int8send(ring_sequence) FROM 5)), 'hex'))
);
COMMENT ON TABLE ingestion.canrover_quarantine IS 'Exact admitted QoS 1 event copies. Ring E only. No accepted message or application work is created for a rejection.';
COMMENT ON COLUMN ingestion.canrover_quarantine.received_at_ms IS 'Host arrival in nonnegative Unix milliseconds, independent of device clocks.';
COMMENT ON COLUMN ingestion.canrover_quarantine.digest IS 'First 16 bytes of SHA-256 over complete stable bytes when available. Never an identity.';
COMMENT ON COLUMN ingestion.canrover_quarantine.first_message_id IS 'Only a verified permanent first rejection owns the original record key.';
-- Unconfirmed damage has no accepted message. Enforce the same immutable
-- device and release binding as for accepted boot events.
CREATE FUNCTION ingestion.guard_canrover_quarantine() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM ingestion.protocol_route_revisions r
        WHERE r.tenant_id = NEW.tenant_id AND r.device_asset_id = NEW.device_asset_id
            AND r.channel_id = NEW.channel_id AND r.revision = NEW.route_revision
            AND r.protocol_package_id = 'canrover.fms' AND r.protocol_package_version = '1'
            AND r.wit_world = 'identity-v1' AND r.policy_version = 1
    ) THEN
        RAISE EXCEPTION 'Invalid CANRover quarantine route' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
COMMENT ON FUNCTION ingestion.guard_canrover_quarantine() IS 'Require the selected identity-v1 boot release for each rejected copy.';
CREATE TRIGGER canrover_quarantine_guard BEFORE INSERT ON ingestion.canrover_quarantine
    FOR EACH ROW EXECUTE FUNCTION ingestion.guard_canrover_quarantine();
-- Evidence cannot be rewritten when alerts are retried.
CREATE TRIGGER canrover_quarantine_immutable BEFORE UPDATE OR DELETE ON ingestion.canrover_quarantine
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();

-- Pending handoff only. The delivery owner can record progress independently.
CREATE TABLE ingestion.canrover_operator_alerts (
    tenant_id text NOT NULL,
    delivery_id bigint NOT NULL,
    status text NOT NULL,
    CONSTRAINT pk_canrover_operator_alerts PRIMARY KEY (tenant_id, delivery_id),
    CONSTRAINT fk_canrover_operator_alerts_copy FOREIGN KEY (tenant_id, delivery_id)
        REFERENCES ingestion.canrover_quarantine (tenant_id, delivery_id) ON DELETE RESTRICT,
    CONSTRAINT ck_canrover_operator_alerts_pending CHECK (status = 'pending')
);
COMMENT ON TABLE ingestion.canrover_operator_alerts IS 'Durable alert queue. Pending does not prove delivery to an operator.';
-- Require the alert by outer commit, including for unattributable damage.
ALTER TABLE ingestion.canrover_quarantine ADD CONSTRAINT fk_canrover_quarantine_alert
    FOREIGN KEY (tenant_id, delivery_id)
    REFERENCES ingestion.canrover_operator_alerts (tenant_id, delivery_id)
    ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED;
-- An outage or a retry must not consume the durable notification.
CREATE TRIGGER canrover_operator_alerts_immutable BEFORE UPDATE OR DELETE ON ingestion.canrover_operator_alerts
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();

-- Reserve a single winner before either kind of terminal write. Each
-- generated reference can only point to the matching complete disposition.
CREATE TABLE ingestion.canrover_outcomes (
    tenant_id text NOT NULL,
    message_id text NOT NULL,
    outcome text NOT NULL,
    accepted_id text GENERATED ALWAYS AS
        (CASE WHEN outcome = 'accepted' THEN message_id END) STORED,
    quarantined_id text GENERATED ALWAYS AS
        (CASE WHEN outcome = 'quarantined' THEN message_id END) STORED,
    CONSTRAINT pk_canrover_outcomes PRIMARY KEY (tenant_id, message_id),
    CONSTRAINT ck_canrover_outcomes_kind CHECK (outcome IN ('accepted', 'quarantined')),
    CONSTRAINT uq_canrover_outcomes_accepted UNIQUE (tenant_id, accepted_id),
    CONSTRAINT uq_canrover_outcomes_quarantined UNIQUE (tenant_id, quarantined_id),
    CONSTRAINT fk_canrover_outcomes_accepted FOREIGN KEY (tenant_id, accepted_id)
        REFERENCES ingestion.canrover_events (tenant_id, message_id)
        ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED,
    CONSTRAINT fk_canrover_outcomes_quarantined FOREIGN KEY (tenant_id, quarantined_id)
        REFERENCES ingestion.canrover_quarantine (tenant_id, first_message_id)
        ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED
);
COMMENT ON TABLE ingestion.canrover_outcomes IS 'First terminal disposition for a v1 record across acceptance and quarantine. Ambiguous copies never compete.';
-- Backfill only keys from the isolated pilot before validating reverse links.
INSERT INTO ingestion.canrover_outcomes (tenant_id, message_id, outcome)
SELECT tenant_id, message_id, outcome FROM ingestion.canrover_events;

ALTER TABLE ingestion.canrover_events ADD CONSTRAINT fk_canrover_events_accepted
    FOREIGN KEY (tenant_id, message_id) REFERENCES ingestion.canrover_outcomes (tenant_id, accepted_id)
    ON DELETE RESTRICT DEFERRABLE INITIALLY DEFERRED;
ALTER TABLE ingestion.canrover_quarantine ADD CONSTRAINT fk_canrover_quarantine_first
    FOREIGN KEY (tenant_id, first_message_id) REFERENCES ingestion.canrover_outcomes (tenant_id, quarantined_id)
    ON DELETE RESTRICT;
ALTER TABLE ingestion.canrover_quarantine ADD CONSTRAINT fk_canrover_quarantine_winner
    FOREIGN KEY (tenant_id, message_id) REFERENCES ingestion.canrover_outcomes (tenant_id, message_id)
    ON DELETE RESTRICT;
-- Neither a conflict nor later application progress may replace the winner.
CREATE TRIGGER canrover_outcomes_immutable BEFORE UPDATE OR DELETE ON ingestion.canrover_outcomes
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
