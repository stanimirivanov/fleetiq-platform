SELECT code, state, pairing_conflict
FROM ingestion.tcp_device_alarms
WHERE tenant_id = 'tenant-a' AND device_asset_id = 'device-a'
ORDER BY code, activation_sequence;
