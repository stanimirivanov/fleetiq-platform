INSERT INTO metadata.relationship_type_definitions (tenant_id,relationship_type_id,version,display_name)
VALUES ('tenant-a','motor',1,'Motor');
INSERT INTO metadata.asset_relationships (tenant_id,relationship_id,latest_revision)
VALUES ('tenant-a','drive',1);
INSERT INTO metadata.asset_relationship_revisions
    (tenant_id,relationship_id,revision,recorded_at_ms,relationship_type_id,relationship_type_version,source_asset_id,target_asset_id,effective_start_ms)
VALUES ('tenant-a','drive',1,100,'motor',1,'asset-b','asset-a',0);
