SELECT device_asset_id
FROM metadata.communication_devices
WHERE tenant_id = $1 AND device_asset_id = $2
FOR NO KEY UPDATE;
