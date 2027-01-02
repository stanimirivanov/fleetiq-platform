-- Apply with TCP writers stopped. Stored keys rewrite the offline copy table
-- under an exclusive lock and validate existing work. No evidence is deleted.
-- Keep these tables and disable TCP writes on application rollback.
ALTER TABLE ingestion.tcp_record_copies
    DROP CONSTRAINT tcp_record_copies_check1,
    DROP CONSTRAINT fk_tcp_record_required_work,
    ADD CONSTRAINT ck_tcp_terminal CHECK (
        (outcome = 'accepted' AND octet_length(body) >= 24) OR outcome = 'quarantined'
    ),
    ADD COLUMN work_id BIGINT GENERATED ALWAYS AS
        (CASE WHEN outcome = 'accepted' THEN copy_id END) STORED,
    ADD COLUMN alert_id BIGINT GENERATED ALWAYS AS
        (CASE WHEN outcome = 'quarantined' THEN copy_id END) STORED,
    ADD UNIQUE (tenant_id, device_asset_id, work_id),
    ADD UNIQUE (tenant_id, device_asset_id, alert_id);

ALTER TABLE ingestion.tcp_pending_interpretations
    ADD FOREIGN KEY (tenant_id, device_asset_id, copy_id)
    REFERENCES ingestion.tcp_record_copies (tenant_id, device_asset_id, work_id);

CREATE TABLE ingestion.tcp_quarantine_alerts (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    copy_id BIGINT NOT NULL,
    received_at_ms BIGINT NOT NULL,
    reason TEXT NOT NULL CHECK (reason IN ('invalid_content', 'changed_body', 'sequence_collision')),
    PRIMARY KEY (tenant_id, device_asset_id, copy_id),
    FOREIGN KEY (tenant_id, device_asset_id, copy_id)
        REFERENCES ingestion.tcp_record_copies (tenant_id, device_asset_id, alert_id)
);
COMMENT ON TABLE ingestion.tcp_quarantine_alerts IS 'Immutable operator alert per exact quarantined copy. Notification delivery is independent of custody.';

ALTER TABLE ingestion.tcp_record_copies
    ADD CONSTRAINT fk_tcp_record_required_work FOREIGN KEY (tenant_id, device_asset_id, work_id)
        REFERENCES ingestion.tcp_pending_interpretations (tenant_id, device_asset_id, copy_id)
        DEFERRABLE INITIALLY DEFERRED,
    ADD CONSTRAINT fk_tcp_record_required_alert FOREIGN KEY (tenant_id, device_asset_id, alert_id)
        REFERENCES ingestion.tcp_quarantine_alerts (tenant_id, device_asset_id, copy_id)
        DEFERRABLE INITIALLY DEFERRED;

CREATE INDEX ix_tcp_all_positions ON ingestion.tcp_record_copies
    (tenant_id, device_asset_id, queue, period_boot, sequence_number);

CREATE TABLE ingestion.tcp_disputed_claims (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    queue SMALLINT NOT NULL CHECK (queue IN (0, 1)),
    period_boot BIGINT NOT NULL CHECK (period_boot BETWEEN 0 AND 4294967295),
    sequence_number BIGINT NOT NULL CHECK (sequence_number BETWEEN 0 AND 4294967295),
    body BYTEA NOT NULL CHECK (octet_length(body) BETWEEN 12 AND 1024),
    CHECK (get_byte(body, 0) = queue),
    CHECK (substring(body FROM 9 FOR 4) = substring(int8send(sequence_number) FROM 5 FOR 4)),
    PRIMARY KEY (tenant_id, device_asset_id, queue, period_boot, sequence_number, body),
    FOREIGN KEY (tenant_id, device_asset_id)
        REFERENCES metadata.communication_devices (tenant_id, device_asset_id)
);
COMMENT ON TABLE ingestion.tcp_disputed_claims IS 'Suspend sequence-only conclusions for this position. Includes all rival bodies even before individual custody commits.';

CREATE TRIGGER tcp_alert_immutable BEFORE UPDATE OR DELETE ON ingestion.tcp_quarantine_alerts
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
CREATE TRIGGER tcp_dispute_immutable BEFORE UPDATE OR DELETE ON ingestion.tcp_disputed_claims
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
