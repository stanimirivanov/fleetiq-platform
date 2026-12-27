//! Synthetic interrupted sends and permanent dispositions through the live handler.
use super::*;
use fleetiq_canrover::StableBytes;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn interrupted_send_does_not_claim_the_intact_retry(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let frame = boot("publish_cbor_hex");
    let truncated = &frame[..frame.len() - 1];
    let (proof, receipt) = live.commit(delivery(truncated, 50)).await.unwrap();
    assert_eq!(receipt, None);
    assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
    live.authorize(&proof, Effect::Settle(EVENT)).await.unwrap();
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
    let (_, receipt) = live.commit(delivery(&frame, 100)).await.unwrap();
    assert_eq!(receipt.unwrap(), expected_ack());
    assert_winner(&pool, &frame).await;

    let evidence: Vec<Vec<u8>> = sqlx::query_scalar(indoc::indoc! { r"
        SELECT q.payload
        FROM ingestion.canrover_quarantine q
            JOIN ingestion.canrover_operator_alerts a USING (tenant_id, delivery_id)
        WHERE q.tenant_id = 'tenant-a'
            AND q.device_asset_id = 'device-a'
            AND q.topic = $1
            AND q.received_at_ms = 50
            AND q.reason = 'malformed'
            AND q.message_id IS NULL
            AND q.digest IS NULL
            AND a.status = 'pending'
        " })
    .bind(EVENT)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(evidence, [truncated]);
}

pub(super) fn invalid_boot(mut frame: Vec<u8>) -> Vec<u8> {
    let severity = frame.windows(4).position(|s| s == b"csev").unwrap();
    frame[severity + 4] = 1;
    frame
}

pub(super) fn quarantine_ack(digest: &str) -> Vec<u8> {
    let mut ack =
        b"\xa3bmtcackbpv\x82\x01\x00dacks\x81\x85ae\x19\x01\x9c\x19\x04\x69kquarantined\x50"
            .to_vec();
    ack.extend(hex(digest));
    ack
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn permanent_rejection_survives_retry_and_divergent_reuse(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let valid = boot("publish_cbor_hex");
    let rejected = invalid_boot(valid.clone());
    let retry = invalid_boot(journal_replay());
    let digest = "6c734884d433e64c1cf573cca14331e0";
    for (millis, frame, expected) in [
        (50, &rejected, digest),
        (60, &retry, digest),
        (100, &valid, "5becc32e691fe8edfcb53cc772ad56d8"),
        (110, &rejected, digest),
    ] {
        let (proof, receipt) = live.commit(delivery(frame, millis)).await.unwrap();
        assert_eq!(receipt.unwrap(), quarantine_ack(expected));
        live.authorize(&proof, Effect::Receipt(ACK)).await.unwrap();
        live.authorize(&proof, Effect::Settle(EVENT)).await.unwrap();
        assert_eq!(counts(&pool).await, (0, 0, 0, 0));
    }
    let rows = sqlx::query!(
        r"
        SELECT q.payload,
            q.digest,
            q.reason,
            o.outcome
        FROM ingestion.canrover_quarantine q
            JOIN ingestion.canrover_operator_alerts a USING (tenant_id, delivery_id)
            JOIN ingestion.canrover_outcomes o USING (tenant_id, message_id)
        WHERE q.tenant_id = 'tenant-a'
            AND q.boot = 412
            AND q.ring_sequence = 1129
            AND a.status = 'pending'
        ORDER BY q.delivery_id
        "
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 4);
    for (row, (reason, frame, hash)) in rows.iter().zip([
        ("invalid_boot", &rejected, digest),
        ("repeat", &retry, digest),
        ("conflict", &valid, "5becc32e691fe8edfcb53cc772ad56d8"),
        ("repeat", &rejected, digest),
    ]) {
        assert_eq!(row.reason, reason);
        assert_eq!(&row.payload, frame);
        assert_eq!(row.digest.as_ref().unwrap(), &hex(hash));
        assert_eq!(row.outcome, "quarantined");
    }
}

pub(super) async fn assert_no_damage(pool: &PgPool) {
    for table in [
        "SELECT count(*) FROM ingestion.canrover_quarantine",
        "SELECT count(*) FROM ingestion.canrover_operator_alerts",
    ] {
        let n: i64 = sqlx::query_scalar(table).fetch_one(pool).await.unwrap();
        assert_eq!(n, 0);
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn unverifiable_or_incompatible_copies_cannot_poison_the_key(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let frame = boot("publish_cbor_hex");
    let mut major = frame.clone();
    let pv = major.windows(3).position(|s| s == b"bpv").unwrap();
    major[pv + 4] = 2;
    let mut unknown_major = major.clone();
    let kind = frame.windows(11).position(|w| w == b"device.boot").unwrap();
    unknown_major[kind..kind + 11].copy_from_slice(b"device.fail");
    let mut wrong_device = frame.clone();
    let sev = frame.windows(4).position(|s| s == b"csev").unwrap();
    wrong_device.splice(sev..sev, *b"cdidcBAD");
    wrong_device[0] += 1;
    let mut bad_time = frame.clone();
    let tp = frame.windows(3).position(|s| s == b"btp").unwrap();
    bad_time.splice(tp + 3..tp + 12, [0]);
    let mut wrong_ring = frame.clone();
    wrong_ring[0] += 1;
    wrong_ring.extend(b"dringat");
    let copies = [
        ("malformed", vec![]),
        ("malformed", frame.repeat(2)),
        ("version", major),
        ("version", unknown_major),
        ("identity", wrong_device),
        ("identity", wrong_ring),
        ("publication", bad_time),
    ];
    for (_, bytes) in &copies {
        let (proof, receipt) = live.commit(delivery(bytes, 50)).await.unwrap();
        assert!(receipt.is_none());
        assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
        live.authorize(&proof, Effect::Settle(EVENT)).await.unwrap();
    }
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
    let rows = sqlx::query!(
        r"
        SELECT q.reason,
            q.payload,
            q.boot,
            q.ring_sequence,
            q.digest,
            q.message_id
        FROM ingestion.canrover_quarantine q
            JOIN ingestion.canrover_operator_alerts a USING (tenant_id, delivery_id)
        WHERE q.tenant_id = 'tenant-a'
        ORDER BY q.delivery_id
        "
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), copies.len());
    for (row, (reason, bytes)) in rows.into_iter().zip(copies) {
        assert_eq!(row.payload, bytes);
        assert_eq!(row.reason, reason);
        assert!(row.message_id.is_none());
        if reason != "malformed" {
            assert_eq!(row.boot, Some(412));
            assert_eq!(row.ring_sequence, Some(1129));
            assert_eq!(row.digest.unwrap().len(), 16);
        }
    }
    let (_, receipt) = live.commit(delivery(&frame, 100)).await.unwrap();
    assert_eq!(receipt.unwrap(), expected_ack());
    assert_winner(&pool, &frame).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn missing_or_altered_bytes_never_allow_settlement(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.lose_bytes ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            NEW.payload := ''::bytea;
            RETURN NEW;
        END
        $$;

        CREATE TRIGGER lose_bytes
            BEFORE INSERT ON ingestion.canrover_quarantine
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.lose_bytes ();
        " })
    .execute(&pool)
    .await
    .unwrap();
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let frame = boot("publish_cbor_hex");
    assert_eq!(
        live.commit(delivery(&frame[..10], 50)).await.unwrap_err(),
        Rejected
    );
    assert_no_damage(&pool).await;
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
}

// T4 is telemetry. Exercise its exact stable bytes as an opaque extension
// of E1 so the live race needs neither a catalogue nor a telemetry acceptance.
fn extended_boot(name: &str, digest: &str) -> Vec<u8> {
    let vectors: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../../contracts/mqtt/canrover/v1/canrover-receipt-v1-vectors.json"
    ))
    .unwrap();
    let record = vectors["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .unwrap();
    let wire = hex(record["publish_cbor_hex"].as_str().unwrap());
    let stable = StableBytes::from_publication(&wire).unwrap();
    assert_eq!(stable.digest().as_slice(), hex(digest));
    assert_eq!(
        stable.as_bytes(),
        hex(record["digest_input_hex"].as_str().unwrap())
    );
    let mut extended = boot("publish_cbor_hex");
    extended[0] += 1;
    extended.extend(b"dtest");
    extended.extend(stable.as_bytes());
    extended
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn concurrent_t4_change_preserves_first_commit_and_queues_its_own_bytes(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut a = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut b = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut first = connection(&pool, &mut a, &mapping, &policy);
    let mut second = connection(&pool, &mut b, &mapping, &policy);
    first.subscribed(false).await.unwrap();
    second.subscribed(true).await.unwrap();
    let frame = extended_boot("T1-history", "29f073ee3725646c5dbd6588c4236d1e");
    let changed = extended_boot("T4-conflict", "81dea20c86a8480633023288806194a1");
    let mut controller = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE ingestion.canrover_application_work IN SHARE MODE")
        .execute(&mut *controller)
        .await
        .unwrap();
    let holder = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
        .fetch_one(&mut *controller)
        .await
        .unwrap();
    let accepted = tokio::time::timeout(Duration::from_secs(20), async {
        let winner = first.commit(delivery(&frame, 100));
        let conflict = second.commit(delivery(&changed, 200));
        tokio::pin!(winner, conflict);
        let writer = tokio::select! {
            _result = &mut winner => panic!("premature winner"),
            pid = blocked(&pool, holder, "relation") => pid,
        };
        tokio::select! {
            _result = &mut winner => panic!("premature winner"),
            _result = &mut conflict => panic!("premature conflict"),
            _pid = blocked(&pool, writer, "transactionid") => {}
        }
        assert_no_damage(&pool).await;
        assert_eq!(counts(&pool).await, (0, 0, 0, 0));
        controller.commit().await.unwrap();
        let (one, two) = tokio::join!(winner, conflict);
        assert_eq!(
            two.unwrap().1.unwrap(),
            quarantine_ack("392c3d62f5e1f96a604cadf42711fe0b")
        );
        one.unwrap().1.unwrap()
    })
    .await
    .expect("conflict must observe the complete first commit");
    let mut expected = expected_ack();
    expected.truncate(expected.len() - 16);
    expected.extend(hex("0bd5b3995d2f4da235e2bc848cbfad7e"));
    assert_eq!(accepted, expected);
    let (_, retry) = first.commit(delivery(&frame, 300)).await.unwrap();
    assert_eq!(retry.unwrap(), accepted);
    assert_eq!(counts(&pool).await, (1, 1, 1, 0));
    let row = sqlx::query!(
        r"
        SELECT m.payload AS original,
            m.received_at_ms,
            q.payload AS conflicting,
            q.digest,
            q.received_at_ms AS later
        FROM ingestion.accepted_messages m
            JOIN ingestion.canrover_quarantine q USING (tenant_id, message_id)
            JOIN ingestion.canrover_operator_alerts a USING (tenant_id, delivery_id)
        WHERE m.tenant_id = 'tenant-a'
            AND q.reason = 'conflict'
            AND a.status = 'pending'
        "
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.original, frame);
    assert_eq!(row.received_at_ms, 100);
    assert_eq!(row.conflicting, changed);
    assert_eq!(row.later, 200);
    assert_eq!(row.digest.unwrap(), hex("392c3d62f5e1f96a604cadf42711fe0b"));
}

pub(super) async fn fail_alert_on_commit(pool: &PgPool) {
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.fail_alert ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            RAISE EXCEPTION 'injected at commit';
        END
        $$;

        CREATE CONSTRAINT TRIGGER fail_alert
            AFTER INSERT ON ingestion.canrover_operator_alerts DEFERRABLE INITIALLY DEFERRED
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.fail_alert ();
        " })
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn failed_commit_cannot_reserve_a_key_or_release_a_receipt(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    fail_alert_on_commit(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut first = connection(&pool, &mut host, &mapping, &policy);
    first.subscribed(false).await.unwrap();
    let frame = boot("publish_cbor_hex");
    let bad = invalid_boot(frame.clone());
    assert_eq!(
        first.commit(delivery(&bad, 50)).await.unwrap_err(),
        Unavailable
    );
    drop(first);
    assert_no_damage(&pool).await;
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
    let mut second = connection(&pool, &mut host, &mapping, &policy);
    second.subscribed(true).await.unwrap();
    let (_, receipt) = second.commit(delivery(&frame, 100)).await.unwrap();
    assert_eq!(receipt.unwrap(), expected_ack());
    assert_winner(&pool, &frame).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn outage_after_commit_cannot_erase_or_reassign_pending_alerts(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let frame = invalid_boot(boot("publish_cbor_hex"));
    let (proof, receipt) = live.commit(delivery(&frame, 50)).await.unwrap();
    assert_eq!(
        receipt.unwrap(),
        quarantine_ack("6c734884d433e64c1cf573cca14331e0")
    );

    // A controlled downstream sink rejects every handoff. Its transaction
    // fails independently of the already committed evidence and notification.
    let mut sink = pool.begin().await.unwrap();
    sqlx::query("CREATE TEMP TABLE unavailable ( delivery_id bigint CHECK (FALSE))")
        .execute(&mut *sink)
        .await
        .unwrap();
    let failure = sqlx::query(indoc::indoc! { r"
        INSERT INTO unavailable (
            delivery_id)
        SELECT delivery_id
        FROM ingestion.canrover_operator_alerts
        WHERE tenant_id = 'tenant-a'
            AND status = 'pending'
        " })
    .execute(&mut *sink)
    .await
    .unwrap_err();
    assert_eq!(
        failure.as_database_error().unwrap().code().as_deref(),
        Some("23514")
    );
    sink.rollback().await.unwrap();
    for command in [
        "UPDATE ingestion.canrover_quarantine SET payload = ''::bytea",
        "DELETE FROM ingestion.canrover_quarantine",
        "DELETE FROM ingestion.canrover_operator_alerts",
        "DELETE FROM ingestion.canrover_outcomes",
    ] {
        let error = sqlx::query(command).execute(&pool).await.unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("23514")
        );
    }
    let error = sqlx::query(indoc::indoc! { r"
        INSERT INTO ingestion.canrover_operator_alerts (
            tenant_id,
            delivery_id,
            status)
        SELECT 'tenant-b',
            delivery_id,
            'pending'
        FROM ingestion.canrover_operator_alerts
        " })
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(
        error.as_database_error().unwrap().constraint(),
        Some("fk_canrover_operator_alerts_copy")
    );
    let saved = sqlx::query_scalar!(
        r"
        SELECT q.payload
        FROM ingestion.canrover_quarantine q
            JOIN ingestion.canrover_operator_alerts a USING (tenant_id, delivery_id)
        WHERE q.tenant_id = 'tenant-a'
            AND a.status = 'pending'
        "
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(saved, [frame]);
    sqlx::query!("UPDATE metadata.tenants SET is_active = FALSE WHERE tenant_id = 'tenant-a'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
    assert!(live.authorize(&proof, Effect::Settle(EVENT)).await.is_err());
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn authority_loss_during_alert_staging_rolls_back_both_rows(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let mut controller = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE ingestion.canrover_operator_alerts IN SHARE MODE")
        .execute(&mut *controller)
        .await
        .unwrap();
    let holder = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
        .fetch_one(&mut *controller)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        let pending = live.commit(delivery(b"truncated", 50));
        tokio::pin!(pending);
        tokio::select! {
            _result = &mut pending => panic!("premature disposition"),
            _pid = blocked(&pool, holder, "relation") => {}
        }
        sqlx::query!(
            "DELETE FROM metadata.asset_external_identifiers WHERE tenant_id = 'tenant-a'"
        )
        .execute(&mut *controller)
        .await
        .unwrap();
        controller.commit().await.unwrap();
        assert_eq!(pending.await.unwrap_err(), Rejected);
    })
    .await
    .expect("lost registration must veto the outer commit");
    assert_no_damage(&pool).await;
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn uncertain_quarantine_requires_fresh_authority_and_full_comparison(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.park_alert ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            PERFORM pg_advisory_xact_lock(757);
            RETURN NEW;
        END
        $$;

        CREATE CONSTRAINT TRIGGER park_alert
            AFTER INSERT ON ingestion.canrover_operator_alerts DEFERRABLE INITIALLY DEFERRED
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.park_alert ();
        " })
    .execute(&pool)
    .await
    .unwrap();
    let mut controller = pool.begin().await.unwrap();
    sqlx::query!("SELECT pg_advisory_xact_lock(757)")
        .execute(&mut *controller)
        .await
        .unwrap();
    let holder = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
        .fetch_one(&mut *controller)
        .await
        .unwrap();
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let bad = invalid_boot(boot("publish_cbor_hex"));
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut first = connection(&pool, &mut host, &mapping, &policy);
        first.subscribed(false).await.unwrap();
        tokio::select! {
            _result = first.commit(delivery(&bad, 50)) => panic!("unconfirmed response"),
            _pid = blocked(&pool, holder, "advisory") => {}
        }
        drop(first);
        assert_no_damage(&pool).await;
        controller.commit().await.unwrap();
        sqlx::query!("SELECT pg_advisory_xact_lock(757)")
            .execute(&pool)
            .await
            .unwrap();
        let original = sqlx::query_scalar!(
            r"
            SELECT q.payload
            FROM ingestion.canrover_quarantine q
                JOIN ingestion.canrover_operator_alerts a USING (tenant_id, delivery_id)
            WHERE q.tenant_id = 'tenant-a'
                AND a.status = 'pending'
            "
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(original, [bad]);
        let mut second = connection(&pool, &mut host, &mapping, &policy);
        second.subscribed(true).await.unwrap();
        let (_, receipt) = second
            .commit(delivery(&invalid_boot(journal_replay()), 200))
            .await
            .unwrap();
        assert_eq!(
            receipt.unwrap(),
            quarantine_ack("6c734884d433e64c1cf573cca14331e0")
        );
    })
    .await
    .expect("a new connection must confirm the complete quarantine");
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
}

#[sqlx::test(migrations = false)]
async fn upgrade_keeps_a_previous_boot_as_the_only_winner(pool: PgPool) {
    fleetiq_postgres::MIGRATOR.run_to(62, &pool).await.unwrap();
    let (mapping, policy) = provision(&pool).await;
    let frame = boot("publish_cbor_hex");
    append_orphan(&pool, &mapping, &frame).await;
    let mut tx = pool.begin().await.unwrap();
    insert_boot(&mut tx, 1129, 1).await.unwrap();
    sqlx::query!(
        r"
        INSERT INTO ingestion.canrover_application_work (
            tenant_id,
            message_id,
            status)
        SELECT tenant_id,
            message_id,
            'pending'
        FROM ingestion.canrover_events
        WHERE tenant_id = 'tenant-a'
        "
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_winner(&pool, &frame).await;
    fleetiq_postgres::MIGRATOR.run(&pool).await.unwrap();
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let (_, receipt) = live.commit(delivery(&journal_replay(), 200)).await.unwrap();
    assert_eq!(receipt.unwrap(), expected_ack());
    let (_, receipt) = live
        .commit(delivery(&invalid_boot(frame.clone()), 300))
        .await
        .unwrap();
    assert_eq!(
        receipt.unwrap(),
        quarantine_ack("6c734884d433e64c1cf573cca14331e0")
    );
    let app = CanroverConsumer {
        pool: pool.clone(),
        tenant: TenantId::new("tenant-a").unwrap(),
    };
    assert!(app.consume_one().await.unwrap());
    assert!(!app.consume_one().await.unwrap());
    assert_winner(&pool, &frame).await;
}

pub(super) struct GuestRejection(pub(super) u32);
impl BootTurn for GuestRejection {
    async fn execute(
        &self,
        release: &ProtocolPackageRelease,
        payload: &[u8],
    ) -> Result<(LiveRequest, LiveDisposition), Failure> {
        let (request, _) = EmptyTurn.execute(release, payload).await?;
        let rejection = LiveDisposition::PackageRejected {
            execution: request.execution,
            consumed: payload.len(),
            code: self.0,
        };
        Ok((request, rejection))
    }
}

pub(super) struct FailedTurn(pub(super) Failure);
impl BootTurn for FailedTurn {
    fn execute(
        &self,
        _: &ProtocolPackageRelease,
        _: &[u8],
    ) -> impl Future<Output = Result<(LiveRequest, LiveDisposition), Failure>> {
        std::future::ready(Err(self.0))
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn worker_failure_and_denied_deliveries_cannot_claim_custody(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let frame = boot("publish_cbor_hex");
    let bad = invalid_boot(frame.clone());
    let worker = FailedTurn(Unavailable);
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &worker,
    );
    live.subscribed(false).await.unwrap();
    assert_eq!(
        live.commit(delivery(&bad, 50)).await.unwrap_err(),
        Unavailable
    );
    drop(live);
    let worker = FailedTurn(Rejected);
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &worker,
    );
    live.subscribed(true).await.unwrap();
    assert_eq!(
        live.commit(delivery(&frame, 50)).await.unwrap_err(),
        Rejected
    );
    for input in [
        Delivery {
            topic: "fms/v1/demo/dev/CR1-000018/evt",
            ..delivery(&bad, 50)
        },
        Delivery {
            retained: true,
            ..delivery(&bad, 50)
        },
        Delivery {
            qos: 0,
            ..delivery(&bad, 50)
        },
        delivery(&[0; 1401], 50),
    ] {
        assert_eq!(live.commit(input).await.unwrap_err(), Rejected);
    }
    assert_eq!(live.commit(delivery(&bad, 60)).await.unwrap_err(), Rejected);
    assert_eq!(
        live.commit(delivery(&frame[..5], 70)).await.unwrap_err(),
        Rejected
    );
    drop(live);
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &GuestRejection(2),
    );
    live.subscribed(true).await.unwrap();
    assert_eq!(live.commit(delivery(&bad, 80)).await.unwrap_err(), Rejected);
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
    assert_eq!(
        live.commit(delivery(&frame, 90)).await.unwrap_err(),
        Rejected
    );
    assert_no_damage(&pool).await;
    let (_, receipt) = live.commit(delivery(&bad, 100)).await.unwrap();
    assert_eq!(
        receipt.unwrap(),
        quarantine_ack("6c734884d433e64c1cf573cca14331e0")
    );
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn a_different_event_kind_can_conflict_but_cannot_win(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let frame = boot("publish_cbor_hex");
    let mut other = frame.clone();
    let start = frame.windows(11).position(|w| w == b"device.boot").unwrap();
    other[start..start + 11].copy_from_slice(b"device.fail");
    let mut unknown_major = other.clone();
    let pv = other.windows(3).position(|s| s == b"bpv").unwrap();
    unknown_major[pv + 4] = 2;
    assert_eq!(
        live.commit(Delivery {
            retained: true,
            ..delivery(&unknown_major, 40)
        })
        .await
        .unwrap_err(),
        Rejected
    );
    assert_eq!(
        live.commit(delivery(&other, 50)).await.unwrap_err(),
        Rejected
    );
    assert_no_damage(&pool).await;
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
    let (_, receipt) = live.commit(delivery(&frame, 100)).await.unwrap();
    assert_eq!(receipt.unwrap(), expected_ack());
    let (_, conflict) = live.commit(delivery(&other, 150)).await.unwrap();
    assert_eq!(
        conflict.unwrap(),
        quarantine_ack("e4c4d19ce3f84c9ce6de11dd411d5fbd")
    );
    assert_winner(&pool, &frame).await;
    let saved = sqlx::query_scalar!(
        r"
        SELECT q.payload
        FROM ingestion.canrover_quarantine q
            JOIN ingestion.canrover_operator_alerts a USING (tenant_id, delivery_id)
        WHERE q.tenant_id = 'tenant-a'
            AND a.status = 'pending'
        "
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(saved, [other]);
}

async fn insert_unpaired_copy(db: &mut PgConnection) -> Result<u64, sqlx::Error> {
    sqlx::query!(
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
            ring)
        SELECT tenant_id,
            device_asset_id,
            channel_id,
            revision,
            'lab',
            'demo',
            'CR1-000017',
            'fms/v1/demo/dev/CR1-000017/evt',
            10,
            ''::bytea,
            'malformed',
            'e'
        FROM ingestion.protocol_route_revisions
        WHERE tenant_id = 'tenant-a'
        "
    )
    .execute(db)
    .await
    .map(|result| result.rows_affected())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn quarantine_must_reference_the_commissioned_release(pool: PgPool) {
    provision_package(&pool, "another.fms").await;
    let mut tx = pool.begin().await.unwrap();
    let error = insert_unpaired_copy(&mut tx).await.unwrap_err();
    assert_eq!(
        error.as_database_error().unwrap().code().as_deref(),
        Some("23514")
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn outer_commit_requires_an_alert_and_a_complete_terminal_outcome(pool: PgPool) {
    provision(&pool).await;
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(insert_unpaired_copy(&mut tx).await.unwrap(), 1);
    let error = tx.commit().await.unwrap_err();
    assert_eq!(
        error.as_database_error().unwrap().constraint(),
        Some("fk_canrover_quarantine_alert")
    );
    for (outcome, constraint) in [
        ("accepted", "fk_canrover_outcomes_accepted"),
        ("quarantined", "fk_canrover_outcomes_quarantined"),
    ] {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query!(
            r"
            INSERT INTO ingestion.canrover_outcomes (
                tenant_id,
                message_id,
                outcome)
            VALUES (
                'tenant-a',
                'missing',
                $1)
            ",
            outcome
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        let error = tx.commit().await.unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().constraint(),
            Some(constraint)
        );
    }
    assert_no_damage(&pool).await;
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
}
