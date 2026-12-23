-- Latest mutable adapter observation for the single-subscriber gateway pilot.
-- Additive, no backfill or history rewrite. Drain checked runtimes for the
-- ledger change and brief FK lock. An empty table means unknown evidence.
-- Keep the generation counter even after expiry so late updates stay fenced.
CREATE TABLE ingestion.mqtt_subscriber_evidence (
    tenant_id text NOT NULL,
    device_asset_id text NOT NULL,
    generation bigint NOT NULL,
    state text NOT NULL,
    observed_at timestamptz NOT NULL,
    CONSTRAINT pk_mqtt_subscriber_evidence PRIMARY KEY (tenant_id, device_asset_id),
    CONSTRAINT fk_mqtt_subscriber_evidence_device FOREIGN KEY (tenant_id, device_asset_id)
        REFERENCES metadata.communication_devices (tenant_id, device_asset_id) ON DELETE RESTRICT,
    CONSTRAINT ck_mqtt_subscriber_evidence_generation CHECK (generation > 0),
    CONSTRAINT ck_mqtt_subscriber_evidence_state CHECK (
        state IN ('connecting', 'connected', 'subscribed', 'disconnected')),
    CONSTRAINT ck_mqtt_subscriber_evidence_clock CHECK (isfinite(observed_at))
);
COMMENT ON TABLE ingestion.mqtt_subscriber_evidence IS
    'Last adapter-to-broker observation for this device scope. Never establishes publisher liveness.';
COMMENT ON COLUMN ingestion.mqtt_subscriber_evidence.generation IS
    'Adapter attempt counter allocated under the device row lock, independent of MQTT topic generation.';
COMMENT ON COLUMN ingestion.mqtt_subscriber_evidence.observed_at IS
    'Database statement clock. Evidence expires after sixty seconds and is unknown before this instant.';
