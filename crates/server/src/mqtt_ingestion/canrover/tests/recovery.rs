//! Exercise original record custody at the authorized live delivery boundary.
use super::*;
use quarantine::GuestRejection;

const RECOVER: &str = "fms/v1/demo/dev/CR1-000017/recover";

fn recovery(payload: &[u8], millis: u64) -> Delivery<'_> {
    Delivery {
        topic: RECOVER,
        ..delivery(payload, millis)
    }
}

fn stored_vector() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let v: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../../contracts/mqtt/canrover/v1/canrover-stored-recovery-v1-vector.json"
    ))
    .unwrap();
    (
        hex(v["recovery"]["recovery_cbor_hex"].as_str().unwrap()),
        hex(v["digest_input_hex"].as_str().unwrap()),
        hex(v["receipt"]["receipt_cbor_hex"].as_str().unwrap()),
    )
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn lost_stored_receipt_restarts_with_one_outcome_and_exact_evidence(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let (wire, raw, expected) = stored_vector();
    for millis in [100, 200] {
        let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
        let mut live = with_worker(
            &pool,
            &mut host,
            &mapping,
            &policy,
            reject_snapshot,
            &GuestRejection(1),
        );
        live.subscribed(millis == 200).await.unwrap();
        let (proof, receipt) = live.commit(recovery(&wire, millis)).await.unwrap();
        assert_eq!(receipt.unwrap(), expected);
        if millis == 200 {
            live.authorize(&proof, Effect::Receipt(ACK)).await.unwrap();
            live.authorize(&proof, Effect::Settle(RECOVER))
                .await
                .unwrap();
        }
    }
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
    let rows = sqlx::query!(
        r"
        SELECT q.payload,
            q.stable_bytes,
            q.reason,
            q.digest,
            q.received_at_ms,
            o.outcome
        FROM ingestion.canrover_quarantine q
            JOIN ingestion.canrover_operator_alerts a USING (tenant_id, delivery_id)
            JOIN ingestion.canrover_outcomes o USING (tenant_id, message_id)
        WHERE q.tenant_id = 'tenant-a'
            AND q.topic = $1
            AND q.boot = 411
            AND q.ring_sequence = 16952
            AND a.status = 'pending'
        ORDER BY q.delivery_id
        ",
        RECOVER
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    for (row, (reason, millis)) in rows.into_iter().zip([("stored", 100), ("repeat", 200)]) {
        assert_eq!(row.payload, wire);
        assert_eq!(row.stable_bytes.unwrap(), raw);
        assert_eq!(row.digest.unwrap(), hex("d76475f097ad3c956c87a27f6ddcff43"));
        assert_eq!(row.reason, reason);
        assert_eq!(row.received_at_ms, millis);
        assert_eq!(row.outcome, "quarantined");
    }
}

// E1 identity, with a fresh digest even when testing contradictory content.
pub(super) fn wrap(raw: &[u8], stored: bool) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut bytes = hex("a7616219019c626d74677265636f76657262707682010062737119046963726177");
    match raw.len() {
        0..=23 => bytes.push(0x40 | u8::try_from(raw.len()).unwrap()),
        24..=255 => bytes.extend([0x58, u8::try_from(raw.len()).unwrap()]),
        _ => {
            bytes.push(0x59);
            bytes.extend(u16::try_from(raw.len()).unwrap().to_be_bytes());
        }
    }
    bytes.extend(raw);
    bytes.extend(b"dringaefdigest\x50");
    bytes.extend(&Sha256::digest(raw)[..16]);
    if stored {
        bytes[0] += 1;
        bytes.extend(b"fstored\xf5");
    }
    bytes
}

struct BootOnly;
impl BootTurn for BootOnly {
    async fn execute(
        &self,
        release: &ProtocolPackageRelease,
        payload: &[u8],
    ) -> Result<(LiveRequest, LiveDisposition), Failure> {
        if payload == boot("digest_input_hex") {
            EmptyTurn.execute(release, payload).await
        } else {
            GuestRejection(1).execute(release, payload).await
        }
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn recovered_boot_survives_lost_receipt_then_ordinary_and_wrapped_retries(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let wire = wrap(&boot("digest_input_hex"), false);
    {
        let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
        let mut first = with_worker(
            &pool,
            &mut host,
            &mapping,
            &policy,
            reject_snapshot,
            &BootOnly,
        );
        first.subscribed(false).await.unwrap();
        let (_, receipt) = first.commit(recovery(&wire, 100)).await.unwrap();
        assert_eq!(receipt.unwrap(), expected_ack());
    }
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(true).await.unwrap();
    let replay = journal_replay();
    for input in [delivery(&replay, 200), recovery(&wire, 300)] {
        let topic = input.topic;
        let (proof, receipt) = live.commit(input).await.unwrap();
        assert_eq!(receipt.unwrap(), expected_ack());
        live.authorize(&proof, Effect::Receipt(ACK)).await.unwrap();
        live.authorize(&proof, Effect::Settle(topic)).await.unwrap();
    }
    assert_eq!(counts(&pool).await, (1, 1, 1, 0));
    let row = sqlx::query!(
        r"
        SELECT e.topic,
            e.history,
            e.stable_bytes,
            m.payload,
            m.received_at_ms
        FROM ingestion.canrover_events e
            JOIN ingestion.accepted_messages m USING (tenant_id, message_id)
        WHERE e.tenant_id = 'tenant-a'
        "
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.payload, wire);
    assert_eq!(row.stable_bytes, boot("digest_input_hex"));
    assert_eq!(row.topic, RECOVER);
    assert!(!row.history);
    assert_eq!(row.received_at_ms, 100);
    quarantine::assert_no_damage(&pool).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn unreadable_normal_content_owns_quarantine_across_retry_and_conflict(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &BootOnly,
    );
    live.subscribed(false).await.unwrap();
    let wire = wrap(&[0x80], false);
    let valid = wrap(&boot("digest_input_hex"), false);
    let digest = "76be8b528d0075f7aae98d6fa57a6d3c";
    for (millis, frame, expected) in [
        (100, &wire, digest),
        (200, &valid, "5becc32e691fe8edfcb53cc772ad56d8"),
        (300, &wire, digest),
    ] {
        let (_, receipt) = live.commit(recovery(frame, millis)).await.unwrap();
        assert_eq!(receipt.unwrap(), quarantine::quarantine_ack(expected));
    }
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
    let reasons = sqlx::query_scalar!(
        r"
        SELECT q.reason
        FROM ingestion.canrover_quarantine q
            JOIN ingestion.canrover_operator_alerts a USING (tenant_id, delivery_id)
        WHERE q.tenant_id = 'tenant-a'
            AND a.status = 'pending'
        ORDER BY q.delivery_id
        "
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(reasons, ["unreadable", "conflict", "repeat"]);
}

fn stored_boot() -> Vec<u8> {
    hex("010100009c010000690400004448000000000000ffffffff80")
}

fn change(mut wire: Vec<u8>, field: &[u8], byte: u8) -> Vec<u8> {
    let at = wire.windows(field.len()).position(|s| s == field).unwrap();
    wire[at + field.len()] = byte;
    wire
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn equal_boot_and_sequence_on_distinct_rings_keep_independent_outcomes(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let frame = boot("publish_cbor_hex");
    let (_, receipt) = live.commit(delivery(&frame, 100)).await.unwrap();
    assert_eq!(receipt.unwrap(), expected_ack());
    drop(live);

    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &GuestRejection(1),
    );
    live.subscribed(true).await.unwrap();
    let mut raw = stored_boot();
    raw[1] = 3;
    let wire = change(wrap(&raw, true), b"dringa", b't');
    let expected = quarantine::quarantine_ack("e767afe8c8527b9f8612bece80c3a4dc");
    let (_, receipt) = live.commit(recovery(&wire, 110)).await.unwrap();
    assert_eq!(receipt.unwrap(), change(expected, b"\x85a", b't'));
    assert_winner(&pool, &frame).await;

    // Copy the T winner as E without changing its original message ID.
    let error = sqlx::query!(
        r"
        INSERT INTO ingestion.canrover_quarantine (
            tenant_id,
            device_asset_id,
            channel_id,
            route_revision,
            authority,
            org,
            did,
            topic,
            received_at_ms,
            payload,
            reason,
            boot,
            ring_sequence,
            stable_bytes,
            message_id,
            ring)
        SELECT q.tenant_id,
            q.device_asset_id,
            q.channel_id,
            q.route_revision,
            q.authority,
            q.org,
            q.did,
            q.topic,
            q.received_at_ms,
            q.payload,
            'repeat',
            q.boot,
            q.ring_sequence,
            q.stable_bytes,
            q.message_id,
            'e'
        FROM ingestion.canrover_quarantine q
            JOIN ingestion.canrover_outcomes o USING (tenant_id, message_id)
        WHERE q.tenant_id = 'tenant-a'
            AND q.ring = 't'
            AND q.boot = 412
            AND q.ring_sequence = 1129
            AND q.reason = 'stored'
            AND o.outcome = 'quarantined'
        "
    )
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(
        error.as_database_error().unwrap().constraint(),
        Some("ck_canrover_quarantine_id")
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn bad_recoveries_preserve_each_alert_without_poisoning_ordinary_delivery(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &GuestRejection(1),
    );
    live.subscribed(false).await.unwrap();
    let raw = boot("digest_input_hex");
    let stored = wrap(&stored_boot(), true);
    let mut broken = vec![
        vec![],
        stored[..stored.len() - 1].to_vec(),
        change(stored.clone(), b"fstored", 0xf4),
        change(stored.clone(), b"bpv\x82", 2),
        change(stored.clone(), b"bmtg", b'X'),
        change(stored.clone(), b"fdigest\x50", 0xff),
        change(stored.clone(), b"dringa", b't'),
        change(stored.clone(), b"bsq\x19\x04", 0x70),
        wrap(&[], false),
        wrap(&stored_boot()[..24], true),
        wrap(&[2], true),
        wrap(&[&stored_boot()[..], &[0, 0, 0]].concat(), true),
        wrap(
            &[
                b"RL\x19\x00\x01\xff\xff\xff\x00\x00\x00\x00".as_slice(),
                &stored_boot(),
            ]
            .concat(),
            true,
        ),
        wrap(&boot("publish_cbor_hex"), false),
        wrap(&change(raw.clone(), b"bpv\x82", 2), false),
        wrap(&change(raw.clone(), b"ab\x19\x01", 0x9d), false),
        wrap(&change(raw.clone(), b"bsq\x19\x04", 0x70), false),
        wrap(&change(raw.clone(), b"bmtc", b'x'), false),
        wrap(&change(raw[..raw.len() - 1].to_vec(), b"bpv\x82", 2), false),
        wrap(
            &change(raw[..raw.len() - 1].to_vec(), b"ab\x19\x01", 0x9d),
            false,
        ),
        // Noncanonical inner maps still expose contradictory or ambiguous
        // claims. A valid outer digest cannot override them.
        wrap(&hex("a2626d7463657674616201"), false),
        wrap(&hex("a2627371190469627076820200"), false),
        wrap(&hex("a2616219019c616219019d"), false),
        wrap(&hex("a2627076820100627076820200"), false),
        wrap(&[0x80; 1100], false),
        wrap(&[2; 1025], true),
    ];
    for field in [b"ah\xf4".as_slice(), b"btp\x00", b"cdidcBAD", b"corgcbad"] {
        let mut wire = stored.clone();
        let pos = if field[0] == b'a' { 6 } else { 29 };
        wire[0] += 1;
        wire.splice(pos..pos, field.iter().copied());
        broken.push(wire);
    }
    for (offset, wrong) in [(1, 3), (2, 4), (3, 1), (4, 0), (8, 0), (20, 0)] {
        let mut bytes = stored_boot();
        bytes[offset] = wrong;
        broken.push(wrap(&bytes, true));
    }
    for (i, wire) in broken.iter().enumerate() {
        let (proof, receipt) = live.commit(recovery(wire, 50)).await.unwrap();
        assert!(receipt.is_none(), "broken case {i}");
        assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
        live.authorize(&proof, Effect::Settle(RECOVER))
            .await
            .unwrap();
    }
    let saved = sqlx::query_scalar!(
        r"
        SELECT q.payload
        FROM ingestion.canrover_quarantine q
            JOIN ingestion.canrover_operator_alerts a USING (tenant_id, delivery_id)
        WHERE q.tenant_id = 'tenant-a'
            AND q.topic = $1
            AND q.message_id IS NULL
            AND a.status = 'pending'
        ORDER BY q.delivery_id
        ",
        RECOVER
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(saved, broken);
    drop(live);
    let mut ordinary = connection(&pool, &mut host, &mapping, &policy);
    ordinary.subscribed(true).await.unwrap();
    let frame = boot("publish_cbor_hex");
    assert_eq!(
        ordinary
            .commit(delivery(&frame, 100))
            .await
            .unwrap()
            .1
            .unwrap(),
        expected_ack()
    );
    assert_winner(&pool, &frame).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn future_header_skips_only_interpretation_and_cannot_replace_the_boot(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let valid = boot("publish_cbor_hex");
    let (_, receipt) = live.commit(delivery(&valid, 100)).await.unwrap();
    assert_eq!(receipt.unwrap(), expected_ack());
    drop(live);
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &BootOnly,
    );
    live.subscribed(true).await.unwrap();
    let (_, mut future, _) = stored_vector();
    future[0] = 2; // The following bytes describe T, boot 411 under v1.
    let wire = wrap(&future, true);
    for broken in [
        change(wire.clone(), b"bpv\x82", 2),
        change(wire.clone(), b"fdigest\x50", 0),
        change(wire.clone(), b"dringa", b'x'),
    ] {
        let (proof, receipt) = live.commit(recovery(&broken, 110)).await.unwrap();
        assert_eq!(receipt, None);
        assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
    }
    for (bytes, hash) in [
        (wire, "5552c7c5f309f81493807ea53bd8f835"),
        (
            wrap(&stored_boot(), true),
            "2a68c2875bad488f2f2d69d04119beca",
        ),
        // Even an opaque future record identical to accepted bytes cannot
        // obtain an acceptance through the stored path.
        (
            wrap(&boot("digest_input_hex"), true),
            "5becc32e691fe8edfcb53cc772ad56d8",
        ),
    ] {
        let (_, receipt) = live.commit(recovery(&bytes, 120)).await.unwrap();
        assert_eq!(receipt.unwrap(), quarantine::quarantine_ack(hash));
    }
    let retry = wrap(&boot("digest_input_hex"), false);
    assert_eq!(
        live.commit(recovery(&retry, 130)).await.unwrap().1.unwrap(),
        expected_ack()
    );
    assert_winner(&pool, &valid).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn denied_delivery_failed_worker_or_failed_alert_grants_no_custody(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let wire = wrap(&stored_boot(), true);
    let worker = quarantine::FailedTurn(Unavailable);
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &worker,
    );
    live.subscribed(false).await.unwrap();
    for denied in [
        Delivery {
            qos: 0,
            ..recovery(&wire, 50)
        },
        Delivery {
            retained: true,
            ..recovery(&wire, 50)
        },
        Delivery {
            topic: "fms/v1/demo/dev/CR1-000018/recover",
            ..recovery(&wire, 50)
        },
    ] {
        assert_eq!(live.commit(denied).await.unwrap_err(), Rejected);
    }
    assert_eq!(
        live.commit(recovery(&wire, 50)).await.unwrap_err(),
        Unavailable
    );
    drop(live);
    quarantine::fail_alert_on_commit(&pool).await;
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &GuestRejection(1),
    );
    live.subscribed(true).await.unwrap();
    assert_eq!(
        live.commit(recovery(&wire, 60)).await.unwrap_err(),
        Unavailable
    );
    drop(live);
    quarantine::assert_no_damage(&pool).await;
    let mut ordinary = connection(&pool, &mut host, &mapping, &policy);
    ordinary.subscribed(true).await.unwrap();
    let frame = boot("publish_cbor_hex");
    assert_eq!(
        ordinary
            .commit(delivery(&frame, 100))
            .await
            .unwrap()
            .1
            .unwrap(),
        expected_ack()
    );
    assert_winner(&pool, &frame).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn unverifiable_wrapper_preserves_readable_ring_without_inventing_one(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &GuestRejection(1),
    );
    live.subscribed(false).await.unwrap();
    let (wire, _, _) = stored_vector();
    for frame in [
        change(wire.clone(), b"fstored", 0xf4),
        change(wire, b"dringa", b'x'),
    ] {
        let (_, receipt) = live.commit(recovery(&frame, 50)).await.unwrap();
        assert_eq!(receipt, None);
    }
    let rings = sqlx::query_scalar!(
        r"
        SELECT ring
        FROM ingestion.canrover_quarantine
        WHERE tenant_id = 'tenant-a'
            AND message_id IS NULL
        ORDER BY delivery_id
        "
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rings, [Some("t".to_string()), None]);
}

#[sqlx::test(migrations = false)]
async fn upgrade_preserves_a_quarantined_event_as_the_recovery_winner(pool: PgPool) {
    fleetiq_postgres::MIGRATOR.run_to(63, &pool).await.unwrap();
    let (mapping, policy) = provision(&pool).await;
    let id = "canrover.v1.6c094f59ecd273908831b74c4184c5a139523c69fc3662906be78fd46f166c96";
    let frame = quarantine::invalid_boot(boot("publish_cbor_hex"));
    let stable = quarantine::invalid_boot(boot("digest_input_hex"));
    let mut tx = pool.begin().await.unwrap();
    sqlx::query!(
        r"
        INSERT INTO ingestion.canrover_outcomes (
            tenant_id,
            message_id,
            outcome)
        VALUES (
            'tenant-a',
            $1,
            'quarantined')
        ",
        id
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        r"
        WITH original AS (
            INSERT INTO ingestion.canrover_quarantine (
                tenant_id,
                device_asset_id,
                channel_id,
                route_revision,
                authority,
                org,
                did,
                topic,
                received_at_ms,
                payload,
                reason,
                boot,
                ring_sequence,
                stable_bytes,
                message_id)
            SELECT tenant_id,
                device_asset_id,
                channel_id,
                revision,
                'lab',
                'demo',
                'CR1-000017',
                $1,
                50,
                $2,
                'invalid_boot',
                412,
                1129,
                $3,
                $4
            FROM ingestion.protocol_route_revisions
            WHERE tenant_id = 'tenant-a'
            RETURNING tenant_id,
                delivery_id)
        INSERT INTO ingestion.canrover_operator_alerts (
            tenant_id,
            delivery_id,
            status)
        SELECT tenant_id,
            delivery_id,
            'pending'
        FROM original
        ",
        EVENT,
        &frame,
        &stable,
        id
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    fleetiq_postgres::MIGRATOR.run(&pool).await.unwrap();
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &GuestRejection(1),
    );
    live.subscribed(false).await.unwrap();
    let (_, receipt) = live
        .commit(recovery(&wrap(&stable, false), 100))
        .await
        .unwrap();
    assert_eq!(
        receipt.unwrap(),
        quarantine::quarantine_ack("6c734884d433e64c1cf573cca14331e0")
    );
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn canrover_diagnostics_keep_stored_recovery_separate_from_acceptance(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let app = diagnostics::operator(&pool).await;
    let (wire, _, expected) = stored_vector();
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &GuestRejection(1),
    );
    live.subscribed(false).await.unwrap();
    for at in [20, 200] {
        let (_, receipt) = live.commit(recovery(&wire, at)).await.unwrap();
        assert_eq!(receipt.unwrap(), expected);
    }
    let observed = diagnostics::read(&app, "tenant-a").await;
    let rejected = &observed["quarantines"]["items"];
    assert_eq!(rejected[1]["disposition"], "stored");
    assert_eq!(rejected[0]["disposition"], "repeat");
    assert_eq!(rejected[0]["recovery"], true);
    assert_eq!(rejected[1]["recovery"], true);
    assert_eq!(rejected[0]["winner"], "quarantined");
    assert_eq!(rejected[0]["record"], rejected[1]["record"]);
    assert_eq!(observed["records"]["items"], serde_json::json!([]));
    assert_eq!(observed["receipts"]["items"], serde_json::json!([]));
}
