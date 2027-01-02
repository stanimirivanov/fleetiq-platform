-- Additive, empty history. Brief FK lock, no backfill or table rewrite.
-- Stop bench listeners before migration or rollback. Retain the high water
-- marks across disconnects, including both types and original bodies.
CREATE TABLE ingestion.tcp_snapshots (
    tenant_id TEXT NOT NULL,
    device_asset_id TEXT NOT NULL,
    generation BIGINT NOT NULL CHECK (generation > 0),
    boot BIGINT NOT NULL CHECK (boot BETWEEN 1 AND 4294967295),
    connection BIGINT NOT NULL CHECK (connection BETWEEN 1 AND 4294967295),
    kind SMALLINT NOT NULL CHECK (kind IN (18, 19)),
    revision BIGINT NOT NULL CHECK (revision BETWEEN 1 AND 4294967295),
    body BYTEA NOT NULL CHECK (octet_length(body) BETWEEN 25 AND 1024),
    facts JSONB NOT NULL CHECK (jsonb_typeof(facts) = 'object'),
    observed_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (tenant_id, device_asset_id, boot, connection, kind, revision),
    FOREIGN KEY (tenant_id, device_asset_id)
        REFERENCES metadata.communication_devices (tenant_id, device_asset_id),
    CHECK (substring(body FROM 1 FOR 12) = substring(int8send(boot) FROM 5)
        || substring(int8send(connection) FROM 5) || substring(int8send(revision) FROM 5))
);
COMMENT ON TABLE ingestion.tcp_snapshots IS 'Accepted rc.3 observations. Neither custody nor authority. Generation belongs to the authorized socket. Observed time is server time only.';
CREATE TRIGGER tcp_snapshot_immutable BEFORE UPDATE OR DELETE ON ingestion.tcp_snapshots
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();
CREATE INDEX ix_tcp_snapshot_generation ON ingestion.tcp_snapshots
    (tenant_id, device_asset_id, generation, kind, revision DESC);

-- An unresolved refusal masks that queue. A new period also invalidates
-- bounds previously sampled under a different allocation history.
CREATE VIEW ingestion.tcp_snapshot_periods AS
SELECT d.tenant_id, d.device_asset_id, q.queue,
    CASE WHEN NOT EXISTS (
        SELECT 1 FROM ingestion.tcp_queue_resets AS r
        WHERE r.tenant_id = d.tenant_id AND r.device_asset_id = d.device_asset_id
            AND r.queue = q.queue AND r.status <> 0 AND r.boot >= p.period
    ) THEN p.period END AS period
FROM metadata.communication_devices AS d
CROSS JOIN (VALUES (0), (1)) AS q(queue)
CROSS JOIN LATERAL (
    SELECT coalesce(max(b.boot), 0) AS period
    FROM ingestion.queue_boundaries AS b
    WHERE b.tenant_id = d.tenant_id AND b.device_asset_id = d.device_asset_id AND b.queue = q.queue
) AS p;

CREATE VIEW ingestion.tcp_current_snapshots AS
SELECT DISTINCT ON (s.tenant_id, s.device_asset_id, s.kind)
    s.tenant_id, s.device_asset_id, s.generation, s.boot, s.connection, s.kind, s.revision,
    s.facts - ARRAY(
        SELECT CASE p.queue WHEN 0 THEN 'events' ELSE 'telemetry' END
        FROM ingestion.tcp_snapshot_periods AS p
        WHERE p.tenant_id = s.tenant_id AND p.device_asset_id = s.device_asset_id
            AND (p.period IS NULL OR p.period IS DISTINCT FROM
                (s.facts -> CASE p.queue WHEN 0 THEN 'events' ELSE 'telemetry' END ->> 'period')::bigint)
    ) AS facts
FROM ingestion.tcp_snapshots AS s
JOIN ingestion.tcp_session_owners AS o USING (tenant_id, device_asset_id, generation)
JOIN ingestion.record_route_heads AS h
    ON h.tenant_id = o.tenant_id AND h.device_asset_id = o.device_asset_id
    AND h.channel_id = o.channel_id AND h.revision = o.revision
JOIN metadata.tenants AS t ON t.tenant_id = s.tenant_id
WHERE o.active AND t.is_active
ORDER BY s.tenant_id, s.device_asset_id, s.kind, s.revision DESC;
COMMENT ON VIEW ingestion.tcp_current_snapshots IS 'Latest valid replacement on the active generation. Missing fields are unknown. Recheck live ownership before every effect.';
