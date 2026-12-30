INSERT INTO ingestion.accepted_messages
    (tenant_id,message_id,device_asset_id,protocol_package_id,protocol_package_version,received_at_ms,payload)
VALUES ('tenant-a','message-2','gateway-1','vendor.protocol','1',4000,'fixture'::bytea);
INSERT INTO ingestion.decoded_message_results
    (tenant_id,message_id,protocol_package_id,protocol_package_version,observation_count)
VALUES ('tenant-a','message-2','vendor.protocol','1',24);
INSERT INTO ingestion.decoded_observations
    (tenant_id,message_id,protocol_package_id,protocol_package_version,output_index,endpoint_id,signal_id,
     device_recorded_at_ms,value_kind,value_integer,source_unit,quality)
SELECT 'tenant-a','message-2','vendor.protocol','1',n,'can-primary','bus.voltage',2000,'integer',n,'volt','uncertain'
FROM generate_series(0,23) AS n;
INSERT INTO history.asset_property_changes
    (tenant_id,message_id,protocol_package_id,protocol_package_version,output_index,binding_id,binding_revision,
     event_time_basis,event_at_ms,resolution_effective_at_ms,resolution_known_at_ms)
SELECT tenant_id,message_id,protocol_package_id,protocol_package_version,output_index,'binding-1',1,
       'device_recorded',device_recorded_at_ms,2000,150
FROM ingestion.decoded_observations WHERE message_id='message-2';
