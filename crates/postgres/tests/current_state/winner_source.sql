-- Populate one complete immutable decoder result. Candidates with the same
-- message identity reuse this result, including both timestamp facts.
WITH accepted AS (
    INSERT INTO ingestion.accepted_messages (
        tenant_id,
        message_id,
        device_asset_id,
        protocol_package_id,
        protocol_package_version,
        received_at_ms,
        payload)
    VALUES (
        'tenant-a',
        $1,
        'gateway-1',
        $2,
        $3,
        $4,
        ''::bytea)
ON CONFLICT
    DO NOTHING
RETURNING tenant_id,
    message_id,
    protocol_package_id,
    protocol_package_version
),
decoded AS (
    INSERT INTO ingestion.decoded_message_results (
        tenant_id,
        message_id,
        protocol_package_id,
        protocol_package_version,
        observation_count)
    SELECT tenant_id,
        message_id,
        protocol_package_id,
        protocol_package_version,
        11
    FROM accepted
    RETURNING tenant_id,
        message_id,
        protocol_package_id,
        protocol_package_version)
INSERT INTO ingestion.decoded_observations (
    tenant_id,
    message_id,
    protocol_package_id,
    protocol_package_version,
    output_index,
    endpoint_id,
    signal_id,
    device_recorded_at_ms,
    value_kind,
    value_integer,
    source_unit,
    quality)
SELECT tenant_id,
    message_id,
    protocol_package_id,
    protocol_package_version,
    output_index,
    'can-primary',
    'bus.voltage',
    $5,
    'integer',
    48,
    'volt',
    'good'
FROM decoded
    CROSS JOIN generate_series(0, 10) AS output_index;
