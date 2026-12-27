-- FMS §4.7. Append the original clock evidence under the same tenant and
-- record key as each immutable acceptance. Fence writers and allow exclusive
-- locks and an index build. No rewrite or CBOR backfill. Legacy assignments
-- remain archived and require their original reader. Use a fresh assignment.
-- Preserve the ledger and fence both readers and writers on rollback.

-- NOT VALID keeps pre-0070 evidence intact but requires complete timing for
-- every new acceptance. The trusted host checks the original stable bytes.
ALTER TABLE ingestion.canrover_events
    ADD COLUMN clock_source text,
    ADD COLUMN source_ms bigint,
    ADD COLUMN clock_age_seconds bigint,
    ADD COLUMN published_at_ms bigint,
    ADD COLUMN anchor_m bigint,
    ADD COLUMN anchor_t bigint,
    ADD CONSTRAINT ck_canrover_acquisition CHECK (
        clock_source IS NOT NULL AND source_ms IS NOT NULL
        AND ((clock_source = 'none' AND source_ms BETWEEN 0 AND 4294967295 AND clock_age_seconds IS NULL)
            OR (clock_source IN ('gnss', 'ntp') AND source_ms BETWEEN 1577836800000 AND 4102444800000
                AND clock_age_seconds IS NOT NULL AND clock_age_seconds BETWEEN 0 AND 4294967295))
        AND (published_at_ms IS NULL OR (topic NOT LIKE '%/recover'
            AND published_at_ms BETWEEN 1577836800000 AND 4102444800000))
        AND ((anchor_m IS NULL AND anchor_t IS NULL)
            OR (ring = 'e' AND NOT device_alarm AND report_ring IS NULL
                AND anchor_m IS NOT NULL AND anchor_m BETWEEN 0 AND 4294967295
                AND anchor_t IS NOT NULL AND anchor_t BETWEEN 1577836800000 AND 4102444800000))) NOT VALID;
COMMENT ON COLUMN ingestion.canrover_events.source_ms IS 'Device acquisition in Unix milliseconds (2020 through 2100) or u32 milliseconds since creating boot when clock_source is none.';
COMMENT ON COLUMN ingestion.canrover_events.clock_source IS 'Original tq.src. NULL only for archived assignments.';
COMMENT ON COLUMN ingestion.canrover_events.clock_age_seconds IS 'Original u32 seconds since last synchronization. Absent for monotonic time.';
COMMENT ON COLUMN ingestion.canrover_events.published_at_ms IS 'First tp in Unix milliseconds. Absent on normal recovery. Never an acquisition timestamp.';
COMMENT ON COLUMN ingestion.canrover_events.anchor_m IS 'Device clock.anchor correspondence in u32 milliseconds since this boot, independent of event time.';
COMMENT ON COLUMN ingestion.canrover_events.anchor_t IS 'UTC Unix milliseconds corresponding to anchor_m. Absent unless both were verified.';

-- Only accepted device anchors can contribute. Identical origins agree
-- even when an anchor is reissued with a different E sequence.
CREATE INDEX ix_canrover_boot_anchors ON ingestion.canrover_events
    (tenant_id, device_asset_id, org, did, boot, ring_sequence) WHERE anchor_m IS NOT NULL;

CREATE VIEW ingestion.canrover_boot_clocks AS
SELECT tenant_id, device_asset_id, org, did, boot,
    min(ring_sequence) AS anchor_sequence,
    CASE WHEN min(anchor_t - anchor_m) = max(anchor_t - anchor_m)
        THEN min(anchor_t - anchor_m) END AS origin_ms
FROM ingestion.canrover_events
WHERE anchor_m IS NOT NULL
GROUP BY tenant_id, device_asset_id, org, did, boot;
COMMENT ON VIEW ingestion.canrover_boot_clocks IS 'One UTC origin per authorized boot. NULL origin indicates contradictory anchors. The lowest E sequence identifies a deterministic witness.';

-- Re-evaluate late evidence in a single snapshot. Signed bigint subtraction
-- precedes addition. Only the final instant must fit the pinned UTC interval.
CREATE VIEW ingestion.canrover_acquisition_times AS
SELECT e.tenant_id, e.device_asset_id, e.org, e.did, e.boot, e.ring, e.ring_sequence,
    e.message_id, e.clock_source, e.source_ms, e.clock_age_seconds,
    e.published_at_ms, m.received_at_ms, e.anchor_m, e.anchor_t, c.anchor_sequence, c.origin_ms,
    c.anchor_sequence IS NOT NULL AND c.origin_ms IS NULL AS anchor_conflict,
    CASE WHEN e.clock_source <> 'none' THEN 'utc'
        WHEN c.origin_ms + e.source_ms BETWEEN 1577836800000 AND 4102444800000 THEN 'anchored'
        ELSE 'unknown' END AS time_basis,
    CASE WHEN e.clock_source <> 'none' THEN e.source_ms
        WHEN c.origin_ms + e.source_ms BETWEEN 1577836800000 AND 4102444800000
            THEN c.origin_ms + e.source_ms END AS acquisition_ms
FROM ingestion.canrover_events e
    JOIN ingestion.accepted_messages m USING (tenant_id, device_asset_id, message_id)
    LEFT JOIN ingestion.canrover_boot_clocks c USING (tenant_id, device_asset_id, org, did, boot)
WHERE e.clock_source IS NOT NULL;
COMMENT ON VIEW ingestion.canrover_acquisition_times IS 'Current acquisition basis for accepted events, alarms and diagnostics. NULL acquisition means time not known. Join completed application results by tenant and message.';

-- Internal normaliser input after isolated validation, before catalogue
-- effects. Resolve the whole batch against one snapshot. The host supplies
-- the authorized device, immutable receipt and original provisioning instant.
-- No tp, delivery order or current clock enters this calculation.
CREATE FUNCTION ingestion.canrover_batch_time(
    p_tenant text, p_device text, p_org text, p_did text, p_boot bigint,
    p_clock text, p_source bigint, p_age bigint, p_received bigint,
    p_provisioned bigint, p_offsets bigint[])
RETURNS TABLE (
    time_basis text, t0 bigint, lo bigint, hi bigint, anchor_sequence bigint,
    clock_source text, source_ms bigint, clock_age_seconds bigint,
    received_at_ms bigint, offsets_ms bigint[], sample_ms bigint[])
LANGUAGE plpgsql STABLE AS $$
DECLARE
    utc_min CONSTANT bigint := 1577836800000;
    utc_max CONSTANT bigint := 4102444800000;
    origin bigint;
    span bigint;
BEGIN
    -- Every offset occupies at least one byte of a bounded publication.
    -- Reject the whole request on bad input, never a partial frame list.
    IF p_tenant IS NULL OR p_device IS NULL OR p_org IS NULL OR p_did IS NULL
        OR p_boot IS NULL OR p_boot NOT BETWEEN 1 AND 4294967295
        OR p_received IS NULL OR p_received < 0 OR p_source IS NULL
        OR p_offsets IS NULL OR cardinality(p_offsets) > 16384
        OR array_ndims(p_offsets) > 1 OR array_lower(p_offsets, 1) <> 1
        OR EXISTS (SELECT 1 FROM unnest(p_offsets) dt WHERE dt IS NULL OR dt NOT BETWEEN 0 AND 4294967295)
    THEN
        RETURN;
    END IF;
    SELECT coalesce(max(dt), 0) INTO span FROM unnest(p_offsets) dt;
    IF p_clock IN ('gnss', 'ntp') AND p_source BETWEEN utc_min AND utc_max
        AND p_age BETWEEN 0 AND 4294967295 THEN
        time_basis := 'utc';
        t0 := p_source;
    ELSIF p_clock = 'none' AND p_source BETWEEN 0 AND 4294967295 AND p_age IS NULL THEN
        SELECT c.origin_ms, c.anchor_sequence INTO origin, anchor_sequence
        FROM ingestion.canrover_boot_clocks c
        WHERE c.tenant_id = p_tenant AND c.device_asset_id = p_device
            AND c.org = p_org AND c.did = p_did AND c.boot = p_boot;
        IF FOUND THEN
            IF origin IS NULL THEN
                RETURN;
            END IF;
            time_basis := 'anchored';
            t0 := origin + p_source;
        ELSE
            -- Only neighboring known boots bound the estimate. A proven
            -- boot origin can predate its first observed acquisition.
            SELECT greatest(a.acquisition_ms, a.anchor_t) INTO lo
            FROM ingestion.canrover_acquisition_times a
            WHERE a.tenant_id = p_tenant AND a.device_asset_id = p_device
                AND a.org = p_org AND a.did = p_did AND a.boot < p_boot
                AND (a.acquisition_ms IS NOT NULL OR a.anchor_t IS NOT NULL)
            ORDER BY a.boot DESC, greatest(a.acquisition_ms, a.anchor_t) DESC
            LIMIT 1;
            lo := coalesce(lo, p_provisioned);
            SELECT least(a.acquisition_ms, a.origin_ms, a.anchor_t) INTO hi
            FROM ingestion.canrover_acquisition_times a
            WHERE a.tenant_id = p_tenant AND a.device_asset_id = p_device
                AND a.org = p_org AND a.did = p_did AND a.boot > p_boot
                AND (a.acquisition_ms IS NOT NULL OR a.anchor_t IS NOT NULL)
            ORDER BY a.boot, least(a.acquisition_ms, a.origin_ms, a.anchor_t)
            LIMIT 1;
            hi := least(hi, p_received);
            IF lo IS NULL OR lo NOT BETWEEN utc_min AND utc_max
                OR hi NOT BETWEEN utc_min AND utc_max OR lo + span > hi THEN
                RETURN;
            END IF;
            -- Move the entire window back together to keep even its last
            -- frame inside the interval. Never change or collapse offsets.
            time_basis := 'est';
            t0 := least(lo + p_source, hi - span);
        END IF;
    ELSE
        RETURN;
    END IF;
    IF t0 NOT BETWEEN utc_min AND utc_max OR t0 + span > utc_max THEN
        RETURN;
    END IF;
    clock_source := p_clock;
    source_ms := p_source;
    clock_age_seconds := p_age;
    received_at_ms := p_received;
    offsets_ms := p_offsets;
    sample_ms := ARRAY(SELECT t0 + dt FROM unnest(p_offsets) WITH ORDINALITY AS f(dt, n) ORDER BY n);
    RETURN NEXT;
END;
$$;
COMMENT ON FUNCTION ingestion.canrover_batch_time IS 'One candidate UTC batch with ordered samples and original basis. No row on inconsistent, out-of-range or conflicting evidence. No custody or revision effects.';
REVOKE EXECUTE ON FUNCTION ingestion.canrover_batch_time FROM PUBLIC;

-- The subscriber cannot prove publisher link quality from broker delivery.
-- A trusted caller must independently establish it for this publication.
CREATE FUNCTION ingestion.canrover_clock_suspect(
    published_at_ms bigint, received_at_ms bigint, connection_good boolean)
RETURNS boolean LANGUAGE sql IMMUTABLE STRICT
    RETURN CASE WHEN connection_good AND received_at_ms >= 0
            AND published_at_ms BETWEEN 1577836800000 AND 4102444800000
        THEN abs(received_at_ms - published_at_ms) > 300000 END;
COMMENT ON FUNCTION ingestion.canrover_clock_suspect IS 'Proposed five-minute publication skew flag. NULL without a verified good connection, valid tp and host receipt. Never adjusts acquisition.';
