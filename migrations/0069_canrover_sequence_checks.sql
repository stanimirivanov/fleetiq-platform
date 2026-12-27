-- Append one loss decision per eligible FMS status and ring. Keep the
-- immutable report and its two checks under the same device lock and commit.
-- Drain writers before adding references. No historical snapshots are
-- eligible retroactively. Retain all history and fence the route on rollback.

-- Only an accepted E event can reset a ring or confirm a final range. Read its immutable
-- projection without waiting for the application. Schedule an exclusive
-- validation scan and index builds. Nullable additions need no rewrite.
ALTER TABLE ingestion.canrover_events
    ADD COLUMN report_ring text,
    ADD COLUMN drop_from bigint,
    ADD COLUMN drop_to bigint,
    ADD COLUMN drop_records bigint,
    ADD COLUMN drop_stuck bigint,
    ADD CONSTRAINT ck_canrover_queue_event CHECK (
        (report_ring IS NULL AND drop_from IS NULL AND drop_to IS NULL
            AND drop_records IS NULL AND drop_stuck IS NULL)
        OR (ring = 'e' AND NOT device_alarm AND report_ring IS NOT NULL AND report_ring IN ('e', 't')
            AND (drop_from IS NULL AND drop_to IS NULL AND drop_records IS NULL AND drop_stuck IS NULL
            OR (drop_from IS NOT NULL AND drop_to IS NOT NULL
            AND drop_from BETWEEN 0 AND drop_to AND drop_to <= 4294967295
            AND (report_ring <> 'e' OR drop_to < ring_sequence)
            AND drop_records IS NOT NULL AND drop_records BETWEEN 1 AND least(4294967295, drop_to - drop_from + 1)
            AND drop_stuck IS NOT NULL AND drop_stuck BETWEEN 0 AND drop_records))));
COMMENT ON COLUMN ingestion.canrover_events.report_ring IS 'Affected ring in an accepted queue.reset or queue.dropped event. NULL drop fields with a report ring indicate reset.';
COMMENT ON COLUMN ingestion.canrover_events.drop_records IS 'Actual drops including failed writes. A span may also include received positions.';
COMMENT ON COLUMN ingestion.canrover_events.drop_stuck IS 'Subset skipped or overwritten while stuck. Zero represents omitted stuck.';

-- Probe the two immutable terminal winners by shared position across boots.
-- Ambiguous damage, conflicts and repeat alerts cannot add coverage.
CREATE INDEX ix_canrover_received_sequence ON ingestion.canrover_events
    (tenant_id, device_asset_id, org, did, ring, ring_sequence, boot);
CREATE INDEX ix_canrover_quarantined_sequence ON ingestion.canrover_quarantine
    (tenant_id, device_asset_id, org, did, ring, ring_sequence, boot)
    WHERE first_message_id IS NOT NULL;

-- The first unexamined sequence and the last eligible oldest are enough
-- to reconstruct the pending interval. An empty decision is still progress.
CREATE TABLE ingestion.canrover_sequence_checks (
    tenant_id text NOT NULL,
    evidence_id bigint NOT NULL,
    device_asset_id text NOT NULL,
    org text NOT NULL,
    did text NOT NULL,
    ring text NOT NULL,
    boot bigint NOT NULL,
    epoch_boot bigint NOT NULL,
    observed_boot bigint NOT NULL,
    oldest bigint NOT NULL,
    next_sequence bigint NOT NULL,
    drop_from bigint,
    drop_to bigint,
    checked_until bigint NOT NULL,
    lost int8multirange NOT NULL,
    CONSTRAINT pk_canrover_sequence_checks PRIMARY KEY (tenant_id, evidence_id, ring),
    CONSTRAINT fk_canrover_sequence_status FOREIGN KEY (tenant_id, evidence_id)
        REFERENCES ingestion.canrover_snapshots (tenant_id, evidence_id) ON DELETE RESTRICT,
    CONSTRAINT ck_canrover_sequence_window CHECK (
        ring IN ('e', 't') AND oldest BETWEEN 0 AND next_sequence
        AND epoch_boot BETWEEN 0 AND observed_boot AND observed_boot <= boot
        AND next_sequence BETWEEN 0 AND 4294967295 AND checked_until BETWEEN 0 AND 4294967295
        AND (drop_from IS NULL AND drop_to IS NULL
            OR drop_from IS NOT NULL AND drop_to IS NOT NULL
            AND drop_from BETWEEN 0 AND drop_to AND drop_to < next_sequence)
        AND lost <@ int8multirange(int8range(0, least(oldest, checked_until))))
);
COMMENT ON TABLE ingestion.canrover_sequence_checks IS 'Immutable normaliser evidence for one ring of an ordered live status. No receipt or application authority.';
COMMENT ON COLUMN ingestion.canrover_sequence_checks.checked_until IS 'Exclusive settled frontier. A journal rewind never reopens a settled interval.';
COMMENT ON COLUMN ingestion.canrover_sequence_checks.epoch_boot IS 'Lower evidence bound at the last accepted reset, even before tracking began. Zero includes earlier creating boots.';
COMMENT ON COLUMN ingestion.canrover_sequence_checks.observed_boot IS 'Boot of the eligible status used as the first observation. Distinguishes reused positions after a late reset.';
COMMENT ON COLUMN ingestion.canrover_sequence_checks.lost IS 'Disjoint unexpected gaps after two eligible reports. Empty means no event.';

-- Read just the previous decision even after subscriber restart.
CREATE INDEX ix_canrover_sequence_head ON ingestion.canrover_sequence_checks
    (tenant_id, device_asset_id, org, did, ring, evidence_id DESC);
-- Revisit only losses observed since a delayed reset's creating boot.
CREATE INDEX ix_canrover_prior_loss ON ingestion.canrover_sequence_checks
    (tenant_id, device_asset_id, org, did, ring, observed_boot, epoch_boot)
    WHERE NOT isempty(lost);
-- The two sources of drop coverage can overlap and arrive in either order.
CREATE INDEX ix_canrover_open_drop ON ingestion.canrover_sequence_checks
    (tenant_id, device_asset_id, org, did, ring, drop_from, drop_to, boot)
    WHERE drop_from IS NOT NULL;
CREATE INDEX ix_canrover_final_drop ON ingestion.canrover_events
    (tenant_id, device_asset_id, org, did, report_ring, drop_from, drop_to, boot)
    WHERE drop_from IS NOT NULL;
-- A reset on the other ring or an ordinary reboot never splits this space.
CREATE INDEX ix_canrover_ring_reset ON ingestion.canrover_events
    (tenant_id, device_asset_id, org, did, report_ring, boot DESC)
    WHERE report_ring IS NOT NULL AND drop_from IS NULL;

-- Keep read-only inspection within the view owner's existing table access.
-- The trusted subscriber uses the same reset definition under its device lock.
CREATE VIEW ingestion.canrover_ring_resets AS
SELECT tenant_id, device_asset_id, org, did, report_ring AS ring, boot
FROM ingestion.canrover_events WHERE report_ring IS NOT NULL AND drop_from IS NULL;
COMMENT ON VIEW ingestion.canrover_ring_resets IS 'Creating boots of accepted ring resets. Replays under one boot do not create further epochs.';

-- Aggregate at most one ordered page of evidence, never one row per missing
-- number. A full page settles through its last covered position. Further
-- spans cannot open a hole before that cut. Stop before a 65th gap so
-- even deliberately fragmented input has a bounded durable result.
CREATE FUNCTION ingestion.canrover_gap_page(
    probe ingestion.canrover_sequence_checks, start_at bigint, stop_at bigint)
    RETURNS TABLE (frontier bigint, gaps int8multirange) LANGUAGE sql STABLE AS $$
    WITH earlier AS MATERIALIZED (
        -- Status can outrun the E reset. Page the already emitted
        -- decisions before expanding their (at most 64) intervals.
        -- Clip first so a straddling decision sorts by its next gap.
        SELECT lost * int8multirange(int8range(start_at, stop_at)) AS remaining
        FROM ingestion.canrover_sequence_checks
        WHERE probe.epoch_boot > 0 AND tenant_id = probe.tenant_id AND device_asset_id = probe.device_asset_id
            AND org = probe.org AND did = probe.did AND ring = probe.ring
            AND observed_boot >= probe.epoch_boot AND epoch_boot < probe.epoch_boot
            AND NOT isempty(lost) AND lost && int8multirange(int8range(start_at, stop_at))
        ORDER BY lower(lost * int8multirange(int8range(start_at, stop_at))), evidence_id LIMIT 64
    ), page AS MATERIALIZED (
        (SELECT ring_sequence AS lo, ring_sequence + 1 AS hi
        FROM ingestion.canrover_events
        WHERE tenant_id = probe.tenant_id AND device_asset_id = probe.device_asset_id
            AND org = probe.org AND did = probe.did AND ring = probe.ring
            AND boot BETWEEN probe.epoch_boot AND probe.boot AND ring_sequence >= start_at AND ring_sequence < stop_at
        ORDER BY ring_sequence LIMIT 4096)
        UNION ALL
        (SELECT ring_sequence, ring_sequence + 1
        FROM ingestion.canrover_quarantine
        WHERE tenant_id = probe.tenant_id AND device_asset_id = probe.device_asset_id
            AND org = probe.org AND did = probe.did AND ring = probe.ring
            AND boot BETWEEN probe.epoch_boot AND probe.boot AND ring_sequence >= start_at AND ring_sequence < stop_at
            AND first_message_id IS NOT NULL
        ORDER BY ring_sequence LIMIT 4096)
        UNION ALL
        (SELECT drop_from, drop_to + 1
        FROM ingestion.canrover_sequence_checks
        WHERE tenant_id = probe.tenant_id AND device_asset_id = probe.device_asset_id
            AND org = probe.org AND did = probe.did AND ring = probe.ring
            AND boot BETWEEN probe.epoch_boot AND probe.boot AND drop_to >= start_at AND drop_from < stop_at
        ORDER BY drop_from, drop_to LIMIT 4096)
        UNION ALL
        (SELECT drop_from, drop_to + 1
        FROM ingestion.canrover_events
        WHERE tenant_id = probe.tenant_id AND device_asset_id = probe.device_asset_id
            AND org = probe.org AND did = probe.did AND report_ring = probe.ring
            AND boot BETWEEN probe.epoch_boot AND probe.boot AND drop_to >= start_at AND drop_from < stop_at
        ORDER BY drop_from, drop_to LIMIT 4096)
        UNION ALL
        SELECT lower(span), upper(span)
        FROM earlier CROSS JOIN LATERAL unnest(remaining) AS span
        UNION ALL
        SELECT probe.drop_from, probe.drop_to + 1
        WHERE probe.drop_to >= start_at AND probe.drop_from < stop_at
        ORDER BY lo, hi LIMIT 4096
    ), coverage AS (
        -- Any unseen prior decision starts at or after the last
        -- selected start. That position itself is already covered.
        SELECT least(stop_at, CASE WHEN count(*) = 4096 THEN max(hi) END,
            (SELECT max(lower(remaining)) + 1 FROM earlier HAVING count(*) = 64)) AS cut,
            coalesce(range_agg(int8range(lo, hi)), '{}'::int8multirange) AS covered
        FROM page
    ), missing AS (
        SELECT cut, int8multirange(int8range(start_at, cut)) - covered AS spans
        FROM coverage
    ), bounded AS (
        SELECT coalesce((SELECT lower(span) FROM unnest(spans) AS span OFFSET 64 LIMIT 1), cut) AS finish,
            spans
        FROM missing
    )
    SELECT finish, spans * int8multirange(int8range(start_at, finish)) FROM bounded;
$$;
COMMENT ON FUNCTION ingestion.canrover_gap_page(ingestion.canrover_sequence_checks, bigint, bigint) IS 'Settle at most 4096 coverage spans and 64 missing intervals per eligible status and ring.';

-- The subscriber holds the device transaction lock before inserting the
-- status. Derive scope from the referenced non-Will report, never a DID
-- alone. A first observation can establish only the tracking floor.
CREATE FUNCTION ingestion.check_canrover_sequence() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    prior ingestion.canrover_sequence_checks%ROWTYPE;
    stop_at bigint;
BEGIN
    SELECT device_asset_id, org, did, alarm_boot
    INTO STRICT NEW.device_asset_id, NEW.org, NEW.did, NEW.boot
    FROM ingestion.canrover_snapshots
    WHERE tenant_id = NEW.tenant_id AND evidence_id = NEW.evidence_id
        AND advanced AND alarm_boot IS NOT NULL
        AND (NEW.ring <> 'e' OR event_next = NEW.next_sequence);

    SELECT * INTO prior
    FROM ingestion.canrover_sequence_checks
    WHERE tenant_id = NEW.tenant_id AND device_asset_id = NEW.device_asset_id
        AND org = NEW.org AND did = NEW.did AND ring = NEW.ring
    ORDER BY evidence_id DESC LIMIT 1;

    NEW.lost := '{}';
    NEW.observed_boot := NEW.boot;
    SELECT coalesce(max(boot), 0) INTO NEW.epoch_boot
    FROM ingestion.canrover_ring_resets
    WHERE tenant_id = NEW.tenant_id AND device_asset_id = NEW.device_asset_id
        AND org = NEW.org AND did = NEW.did AND ring = NEW.ring AND boot <= NEW.boot;
    IF prior.evidence_id IS NULL THEN
        NEW.checked_until := NEW.oldest;
    ELSIF prior.evidence_id >= NEW.evidence_id OR prior.boot > NEW.boot THEN
        RAISE EXCEPTION 'Out of order CANRover status' USING ERRCODE = '23514';
    -- A late reset invalidates older coverage even in the initial
    -- tracking boot. Preserve the initial floor unless the ring
    -- restarted after tracking began.
    ELSIF NEW.epoch_boot > prior.epoch_boot THEN
        SELECT CASE WHEN NEW.epoch_boot > boot THEN 0 ELSE oldest END
        INTO STRICT NEW.checked_until
        FROM ingestion.canrover_sequence_checks
        WHERE tenant_id = NEW.tenant_id AND device_asset_id = NEW.device_asset_id
            AND org = NEW.org AND did = NEW.did AND ring = NEW.ring
        ORDER BY evidence_id LIMIT 1;
    ELSE
        NEW.observed_boot := prior.boot;
        stop_at := least(prior.oldest, NEW.oldest);
        NEW.checked_until := prior.checked_until;
        IF stop_at > prior.checked_until THEN
            SELECT frontier, gaps INTO STRICT NEW.checked_until, NEW.lost
            FROM ingestion.canrover_gap_page(NEW, prior.checked_until, stop_at);
        END IF;
    END IF;
    RETURN NEW;
END;
$$;
COMMENT ON FUNCTION ingestion.check_canrover_sequence() IS 'Derive the next ring checkpoint in subscriber processing order, independently of device time.';
CREATE TRIGGER canrover_sequence_check BEFORE INSERT ON ingestion.canrover_sequence_checks
    FOR EACH ROW EXECUTE FUNCTION ingestion.check_canrover_sequence();
-- Rollback and restart must retain both empty checks and emitted losses.
CREATE TRIGGER canrover_sequence_checks_immutable BEFORE UPDATE OR DELETE ON ingestion.canrover_sequence_checks
    FOR EACH ROW EXECUTE FUNCTION ingestion.reject_protocol_artifact_mutation();

-- One stable, bounded event per reporting status and affected ring.
-- The wire contract uses inclusive ends, unlike PostgreSQL integer ranges.
CREATE VIEW ingestion.canrover_loss_events AS
SELECT tenant_id, device_asset_id, org, did, evidence_id, ring, boot, epoch_boot, observed_boot,
    'data.lost'::text AS event_key, 2 AS severity,
    (SELECT jsonb_agg(jsonb_build_array(lower(span), upper(span) - 1) ORDER BY lower(span))
        FROM unnest(lost) AS span) AS sq
FROM ingestion.canrover_sequence_checks
WHERE NOT isempty(lost);
COMMENT ON VIEW ingestion.canrover_loss_events IS 'Durable data.lost evidence keyed by tenant, status evidence ID and ring. No broker delivery implied.';

-- Inspection only. The bounded writer never aggregates the history views.
CREATE VIEW ingestion.canrover_drop_evidence AS
WITH reports AS (
    SELECT tenant_id, device_asset_id, org, did, ring, boot, drop_from, drop_to,
        NULL::bigint AS records, NULL::bigint AS stuck
    FROM ingestion.canrover_sequence_checks WHERE drop_from IS NOT NULL
    UNION ALL
    SELECT tenant_id, device_asset_id, org, did, report_ring, boot, drop_from, drop_to, drop_records, drop_stuck
    FROM ingestion.canrover_events WHERE drop_from IS NOT NULL
)
SELECT r.*, (SELECT coalesce(max(s.boot), 0) FROM ingestion.canrover_ring_resets s
    WHERE s.tenant_id = r.tenant_id AND s.device_asset_id = r.device_asset_id
        AND s.org = r.org AND s.did = r.did AND s.ring = r.ring AND s.boot <= r.boot) AS epoch_boot
FROM reports r;
COMMENT ON VIEW ingestion.canrover_drop_evidence IS 'Open status and final event ranges assigned to the latest known reset at their creating boot.';

-- Collapse identical reissues. Overlapping counts have no additive meaning.
CREATE VIEW ingestion.canrover_drop_reports AS
SELECT DISTINCT tenant_id, device_asset_id, org, did, ring, epoch_boot, drop_from, drop_to, records, stuck
FROM ingestion.canrover_drop_evidence WHERE records IS NOT NULL;
COMMENT ON VIEW ingestion.canrover_drop_reports IS 'Distinct device claims per epoch. NOR failures and overwrites are indistinguishable in recs. Never sum overlapping reports.';

CREATE VIEW ingestion.canrover_drop_ranges AS
WITH merged AS (
    SELECT tenant_id, device_asset_id, org, did, ring, epoch_boot,
        range_agg(int8range(drop_from, drop_to, '[]')) AS known,
        coalesce(range_agg(int8range(drop_from, drop_to, '[]'))
            FILTER (WHERE records IS NOT NULL), '{}'::int8multirange) AS confirmed
    FROM ingestion.canrover_drop_evidence GROUP BY tenant_id, device_asset_id, org, did, ring, epoch_boot
)
SELECT tenant_id, device_asset_id, org, did, ring, epoch_boot, known - confirmed AS outstanding, confirmed
FROM merged;
COMMENT ON VIEW ingestion.canrover_drop_ranges IS 'Open status coverage minus accepted final coverage. Half-open intervals explain holes, never counts.';
