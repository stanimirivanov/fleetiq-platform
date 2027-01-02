WITH candidate AS MATERIALIZED (
    SELECT r.tenant_id, r.device_asset_id, r.copy_id, r.revision, r.samples,
        'tcp-bench-' || r.copy_id || '-' || r.revision AS message_id,
        w.reader ->> 'package_id' AS protocol_package_id,
        w.reader ->> 'package_version' AS protocol_package_version,
        w.received_at_ms, c.body
    FROM ingestion.tcp_decode_revisions AS r
    JOIN metadata.tenants AS t USING (tenant_id)
    JOIN ingestion.tcp_pending_interpretations AS w USING (tenant_id, device_asset_id, copy_id)
    JOIN ingestion.tcp_record_copies AS c USING (tenant_id, device_asset_id, copy_id)
    LEFT JOIN ingestion.tcp_signal_projections AS p USING (tenant_id, device_asset_id, copy_id, revision)
    WHERE t.is_active AND p.message_id IS NULL
    ORDER BY r.generation
    LIMIT 1
    FOR UPDATE OF r SKIP LOCKED
    FOR SHARE OF t SKIP LOCKED
),
signals AS MATERIALIZED (
    SELECT s.ordinal, s.capture_ms, s.bench_level_half_units,
        row_number() OVER (ORDER BY s.ordinal) - 1 AS output_index
    FROM candidate AS c
    CROSS JOIN LATERAL jsonb_to_recordset(c.samples) AS s (
        ordinal INTEGER, capture_ms NUMERIC, quality TEXT, bench_level_half_units INTEGER
    )
    WHERE s.quality = 'decoded'
),
original AS (
    INSERT INTO ingestion.accepted_messages (
        tenant_id, message_id, device_asset_id, protocol_package_id, protocol_package_version, received_at_ms, payload
    )
    SELECT tenant_id, message_id, device_asset_id, protocol_package_id, protocol_package_version, received_at_ms, body
    FROM candidate
    RETURNING tenant_id, message_id, protocol_package_id, protocol_package_version
),
result AS (
    INSERT INTO ingestion.decoded_message_results (
        tenant_id, message_id, protocol_package_id, protocol_package_version, observation_count
    )
    SELECT tenant_id, message_id, protocol_package_id, protocol_package_version, (SELECT count(*) FROM signals)
    FROM original
    RETURNING tenant_id, message_id, protocol_package_id, protocol_package_version
),
observations AS (
    INSERT INTO ingestion.decoded_observations (
        tenant_id, message_id, protocol_package_id, protocol_package_version, output_index,
        endpoint_id, signal_id, device_recorded_at_ms, value_kind, value_decimal, quality
    )
    SELECT tenant_id, message_id, protocol_package_id, protocol_package_version, output_index,
        'can0', 'bench.level', capture_ms::bigint, 'decimal', trim_scale(bench_level_half_units * 0.5), 'good'
    FROM result CROSS JOIN signals
)
INSERT INTO ingestion.tcp_signal_projections (
    tenant_id, device_asset_id, copy_id, revision, message_id, protocol_package_id, protocol_package_version, source_ordinals
)
SELECT tenant_id, device_asset_id, copy_id, revision, message_id, protocol_package_id, protocol_package_version,
    ARRAY(SELECT ordinal FROM signals ORDER BY output_index)
FROM candidate;
