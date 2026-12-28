-- Append tenant-owned historical interpretations without touching custody,
-- equipment or application work. Drain writers and publishers for exclusive
-- locks, validation scans and a replacement unique index. No rewrite or
-- decoding backfill. Fence prior binaries and preserve all cursors on rollback.

-- Each correction is its own immutable, single-message outbox. Revision 1
-- stays with the original equipment decision, including for old assignments.
CREATE TABLE ingestion.canrover_corrections (
    tenant_id text NOT NULL,
    message_id text NOT NULL,
    rev integer NOT NULL,
    context jsonb NOT NULL,
    body jsonb NOT NULL,
    CONSTRAINT pk_canrover_corrections PRIMARY KEY (tenant_id, message_id, rev),
    CONSTRAINT fk_canrover_correction_first FOREIGN KEY (tenant_id, message_id)
        REFERENCES ingestion.canrover_normalisations (tenant_id, message_id) ON DELETE RESTRICT,
    CONSTRAINT ck_canrover_correction CHECK ((
        rev > 1 AND body @> '{"mt":"tlm","src":"a1","bus":0}'
        AND body->'rev' = to_jsonb(rev)
        AND body->>'cat' IN ('778f39368af46d84', 'b5a1faa0f7f14870')
        AND jsonb_typeof(body->'samples') = 'array'
        AND jsonb_typeof(body->'frames') = 'array'
        AND jsonb_typeof(body->'t0') = 'number'
        AND (body->>'t0')::bigint BETWEEN 1577836800000
            AND 4102444800000 - ingestion.canrover_frame_span(body->'frames')
        AND context @> '{"version":1,"worker":{"turn":{"identity":null}}}'
        AND context#>'{worker,turn,replies}' = '[]'::jsonb
        AND jsonb_typeof(context#>'{worker,turn,outputs}') = 'array'
        AND context#>'{resolution,t0}' = body->'t0'
        AND context#>>'{resolution,basis,source}' IN ('device','anchored','estimated')
    ) IS TRUE)
);
COMMENT ON TABLE ingestion.canrover_corrections IS 'Later decoded telemetry only. Keep the original raw input, receipt, equipment decisions and every prior interpretation.';
COMMENT ON COLUMN ingestion.canrover_corrections.context IS 'Exact isolated worker proposal, admitted artifact, selected acquisition UTC in Unix milliseconds, basis and original schedule.';
COMMENT ON COLUMN ingestion.canrover_corrections.body IS 'One logical telemetry publication with selected hash16, stable source identity, frame offsets and loss evidence.';

-- The FMS key belongs to the original accepted event. Delivery order and
-- acknowledgement state have no role in selecting its highest revision.
CREATE VIEW ingestion.canrover_latest_decoded WITH (security_invoker = true) AS
SELECT n.tenant_id, n.message_id, coalesce(c.rev, 1) AS rev,
    coalesce(c.context, n.context) AS context, coalesce(c.body, n.revision) AS body
FROM ingestion.canrover_normalisations n
    LEFT JOIN LATERAL (
        SELECT rev, context, body
        FROM ingestion.canrover_corrections
        WHERE tenant_id = n.tenant_id AND message_id = n.message_id
        ORDER BY rev DESC
        LIMIT 1
    ) c ON TRUE
WHERE n.revision IS NOT NULL;
COMMENT ON VIEW ingestion.canrover_latest_decoded IS 'Highest committed interpretation per tenant and accepted batch. Join the event for original device and boot identity.';

-- A clock.anchor correspondence alone supplies no wire quality. Resolve
-- the same commissioned witness for admission and delivery. A legacy alarm
-- without a boot still needs an unambiguous E sequence across boots.
CREATE FUNCTION ingestion.canrover_anchor_quality(p_event ingestion.canrover_events, p_body jsonb)
RETURNS jsonb LANGUAGE sql STABLE STRICT AS $$
    SELECT jsonb_build_object('src', min(a.clock_source), 'age', min(a.clock_age_seconds))
    FROM ingestion.canrover_events a
    WHERE a.tenant_id = p_event.tenant_id
        AND a.device_asset_id = p_event.device_asset_id
        AND a.org = p_event.org AND a.did = p_event.did
        AND a.channel_id = p_event.channel_id AND a.route_revision = p_event.route_revision
        AND a.authority = p_event.authority
        AND a.anchor_m IS NOT NULL
        AND a.ring_sequence = (p_body#>>'{tq,anchor_sequence}')::bigint
        AND a.boot = CASE WHEN p_body->>'mt' = 'tlm' THEN p_event.boot
            ELSE coalesce((p_body#>>'{tq,anchor_boot}')::bigint, a.boot) END
    HAVING count(*) = 1 AND min(a.clock_source) IN ('gnss', 'ntp')
        AND min(a.clock_age_seconds) BETWEEN 0 AND 4294967295
$$;
COMMENT ON FUNCTION ingestion.canrover_anchor_quality(ingestion.canrover_events, jsonb) IS 'Original clock source and u32 age in seconds for the unique publishable witness. NULL otherwise.';
REVOKE EXECUTE ON FUNCTION ingestion.canrover_anchor_quality(ingestion.canrover_events, jsonb) FROM PUBLIC;

-- The host verifies every reading against retained bytes. At the durable
-- boundary allow one forward step on one axis. A time update cannot change
-- samples. A catalogue change cannot reverse an earlier clock decision.
CREATE FUNCTION ingestion.guard_canrover_correction() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    prior ingestion.canrover_latest_decoded%ROWTYPE;
    basis jsonb;
    previous jsonb;
BEGIN
    SELECT * INTO STRICT prior
    FROM ingestion.canrover_latest_decoded
    WHERE tenant_id = NEW.tenant_id AND message_id = NEW.message_id;
    previous := prior.context#>'{resolution,basis}';
    basis := NEW.context#>'{resolution,basis}';
    IF basis->>'source' = 'anchored' AND NOT EXISTS (
        SELECT 1 FROM ingestion.canrover_events e
        WHERE e.tenant_id = NEW.tenant_id AND e.message_id = NEW.message_id
            AND ingestion.canrover_anchor_quality(e, NEW.body) IS NOT NULL
    ) THEN
        RAISE EXCEPTION 'Unpublishable CANRover anchor'
            USING ERRCODE = '23514', CONSTRAINT = 'ck_canrover_correction_anchor';
    END IF;
    IF (NEW.rev = prior.rev + 1
        AND NEW.context->'artifact' = prior.context->'artifact'
        AND NEW.context->'template' = prior.context->'template'
        AND NEW.context#>'{worker,execution}' = prior.context#>'{worker,execution}'
        AND NEW.context#>'{worker,turn,consumed}' = prior.context#>'{worker,turn,consumed}'
        AND NEW.context#>'{worker,turn,state}' = CASE NEW.body->>'cat'
            WHEN '778f39368af46d84' THEN '[]'::jsonb
            -- ASCII hash16 is the entire historical guest selector.
            WHEN 'b5a1faa0f7f14870' THEN '[98,53,97,49,102,97,97,48,102,55,102,49,52,56,55,48]'::jsonb
        END
        AND (
            (prior.body->>'cat' = '778f39368af46d84' AND NEW.body->>'cat' = 'b5a1faa0f7f14870'
                AND NEW.context->'resolution' = prior.context->'resolution'
                AND NEW.body - 'rev' - 'cat' - 'samples' = prior.body - 'rev' - 'cat' - 'samples'
                AND jsonb_array_length(NEW.body->'samples') = jsonb_array_length(prior.body->'samples')
                AND NOT EXISTS (
                    SELECT 1 FROM jsonb_array_elements(NEW.body->'samples') WITH ORDINALITY AS s(sample, i)
                    WHERE sample - 'v' - 'q' IS DISTINCT FROM
                        (prior.body->'samples'->(i::integer - 1)) - 'v' - 'q'))
            OR (previous->>'source' = 'estimated'
                AND NEW.body - 'rev' - 't0' - 'tq' - 'frames' =
                    prior.body - 'rev' - 't0' - 'tq' - 'frames'
                AND NEW.context->'worker' = prior.context->'worker'
                AND jsonb_array_length(NEW.body->'frames') = jsonb_array_length(prior.body->'frames')
                AND NOT EXISTS (
                    SELECT 1 FROM jsonb_array_elements(NEW.body->'frames') WITH ORDINALITY AS f(frame, i)
                    WHERE frame - 't' IS DISTINCT FROM (prior.body->'frames'->(i::integer - 1)) - 't'
                        OR (frame->>'t')::bigint IS DISTINCT FROM
                            (NEW.body->>'t0')::bigint + (frame->>'dt')::bigint)
                AND ((basis->>'source' = 'anchored'
                        AND NEW.body->'tq' = jsonb_build_object('anchor_sequence', basis->'witness')
                        AND EXISTS (
                            SELECT 1 FROM ingestion.canrover_acquisition_times a
                            WHERE a.tenant_id = NEW.tenant_id AND a.message_id = NEW.message_id
                                AND a.time_basis = 'anchored' AND a.anchor_sequence = (basis->>'witness')::bigint
                                AND a.acquisition_ms = (NEW.body->>'t0')::bigint))
                    OR (basis->>'source' = 'estimated'
                        AND NEW.body->'tq' = jsonb_build_object('src', 'est', 'lo', basis->'lo', 'hi', basis->'hi')
                        AND (basis->>'lo')::bigint >= (previous->>'lo')::bigint
                        AND (basis->>'hi')::bigint <= (previous->>'hi')::bigint
                        AND ((basis->>'lo')::bigint > (previous->>'lo')::bigint
                            OR (basis->>'hi')::bigint < (previous->>'hi')::bigint)
                        AND (NEW.body->>'t0')::bigint BETWEEN (basis->>'lo')::bigint
                            AND (basis->>'hi')::bigint - ingestion.canrover_frame_span(NEW.body->'frames'))))
        )) IS NOT TRUE THEN
        RAISE EXCEPTION 'Invalid CANRover interpretation' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
COMMENT ON FUNCTION ingestion.guard_canrover_correction() IS 'Require a contiguous revision, fixed source and evidence, and one forward clock or catalogue change.';
-- The device transaction lock orders corrections with clock and custody writes.
CREATE TRIGGER canrover_correction_guard BEFORE INSERT ON ingestion.canrover_corrections
    FOR EACH ROW EXECUTE FUNCTION ingestion.guard_canrover_correction();
-- Even a completed or superseded revision remains historical evidence.
CREATE TRIGGER canrover_corrections_immutable BEFORE UPDATE OR DELETE ON ingestion.canrover_corrections
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();

-- NULL denotes the original turn or a loss. Each later revision references
-- one exact body and owns a new cursor, independent of all earlier PUBACKs.
ALTER TABLE ingestion.canrover_publications
    ADD COLUMN correction_rev integer,
    DROP CONSTRAINT uq_canrover_publication_turn,
    ADD CONSTRAINT ck_canrover_publication_correction CHECK (
        correction_rev IS NULL OR (message_id IS NOT NULL AND message_count = 1)),
    ADD CONSTRAINT fk_canrover_publication_correction FOREIGN KEY (tenant_id, message_id, correction_rev)
        REFERENCES ingestion.canrover_corrections (tenant_id, message_id, rev) ON DELETE RESTRICT;
COMMENT ON COLUMN ingestion.canrover_publications.correction_rev IS 'NULL for losses and original turns. Otherwise send only this decoded revision.';
-- Keep one original cursor per turn and one more per correction.
CREATE UNIQUE INDEX uq_canrover_publication_turn ON ingestion.canrover_publications
    (tenant_id, message_id, coalesce(correction_rev, 1));

-- Keep the 0072 ordering and progress guard. A correction has only one
-- ordinal regardless of alarms or events in the original turn.
CREATE OR REPLACE FUNCTION ingestion.guard_canrover_publication() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'INSERT' AND NEW.ordinal = 0 THEN
        IF NEW.message_id IS NOT NULL THEN
            SELECT e.device_asset_id, CASE WHEN NEW.correction_rev IS NULL THEN n.message_count ELSE 1 END
            INTO STRICT NEW.device_asset_id, NEW.message_count
            FROM ingestion.canrover_normalisations n
                JOIN ingestion.canrover_events e USING (tenant_id, message_id)
            WHERE n.tenant_id = NEW.tenant_id AND n.message_id = NEW.message_id;
        ELSE
            SELECT s.device_asset_id,
                CASE WHEN s.received_at_ms BETWEEN 1577836800000 AND 4102444800000 THEN s.received_at_ms
                    ELSE floor(extract(epoch FROM statement_timestamp()) * 1000)::bigint END
            INTO STRICT NEW.device_asset_id, NEW.event_start_ms
            FROM ingestion.canrover_snapshots s
                JOIN ingestion.canrover_sequence_checks c USING (tenant_id, evidence_id)
            WHERE s.tenant_id = NEW.tenant_id AND s.evidence_id = NEW.evidence_id
                AND c.ring = NEW.ring AND NOT isempty(c.lost);
            NEW.message_count := 1;
            SELECT greatest(NEW.event_start_ms, max(event_ms) + 1) INTO NEW.event_ms
            FROM ingestion.canrover_publications
            WHERE tenant_id = NEW.tenant_id AND device_asset_id = NEW.device_asset_id
                AND ring = NEW.ring;
        END IF;
        RETURN NEW;
    ELSIF TG_OP = 'UPDATE' AND NEW.ordinal = OLD.ordinal + 1
        AND (to_jsonb(NEW) - 'ordinal') = (to_jsonb(OLD) - 'ordinal')
        AND NOT EXISTS (
            SELECT 1 FROM ingestion.canrover_publications
            WHERE tenant_id = OLD.tenant_id AND device_asset_id = OLD.device_asset_id
                AND ordinal < message_count AND publication_id < OLD.publication_id
        ) THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'Invalid CANRover publication progress' USING ERRCODE = '23514';
END;
$$;

-- No committed correction can lack its own delivery obligation.
CREATE FUNCTION ingestion.enqueue_canrover_correction() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO ingestion.canrover_publications (tenant_id, message_id, correction_rev)
    VALUES (NEW.tenant_id, NEW.message_id, NEW.rev);
    IF NOT FOUND THEN
        RAISE EXCEPTION 'Missing CANRover correction cursor' USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END;
$$;
COMMENT ON FUNCTION ingestion.enqueue_canrover_correction() IS 'Reserve delivery under the device lock in the same commit as the interpretation.';
CREATE TRIGGER canrover_correction_publication AFTER INSERT ON ingestion.canrover_corrections
    FOR EACH ROW EXECUTE FUNCTION ingestion.enqueue_canrover_correction();

-- Join by revision so an old retry always carries its original content.
CREATE VIEW ingestion.canrover_publication_messages WITH (security_invoker = true) AS
SELECT tenant_id, message_id, 1 AS rev, ordinal, kind, body FROM ingestion.canrover_outbox
UNION ALL
SELECT tenant_id, message_id, rev, 0, 'tlm', body FROM ingestion.canrover_corrections;
COMMENT ON VIEW ingestion.canrover_publication_messages IS 'Immutable normaliser message at an exact cursor revision and ordinal.';
