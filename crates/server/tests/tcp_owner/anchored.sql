SELECT a.ordinal, a.derived_ms::bigint, c.body, d.observation_count
FROM ingestion.tcp_bench_anchored_samples AS a
JOIN ingestion.tcp_record_copies AS c USING (tenant_id, device_asset_id, copy_id)
JOIN ingestion.tcp_signal_projections AS p USING (tenant_id, device_asset_id, copy_id, revision)
JOIN ingestion.decoded_message_results AS d USING (tenant_id, message_id, protocol_package_id, protocol_package_version)
WHERE a.fd
ORDER BY a.ordinal;
