use super::*;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn resumed_metadata_retry_replaces_slots_once_after_a_suppressed_insert(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.stage_snapshot = None;
    live.subscribed(false).await.unwrap();
    let read = reader(&live);
    live.commit(retained(META, &example("meta"), 10))
        .await
        .unwrap();
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.suppress_report ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            RETURN NULL;
        END
        $$;

        CREATE TRIGGER suppress_report
            BEFORE INSERT ON ingestion.canrover_snapshots
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.suppress_report ();
        " })
    .execute(&pool)
    .await
    .unwrap();
    let changed = without_slots();
    assert_eq!(
        live.commit(retained(META, &changed, 20)).await.unwrap_err(),
        Rejected
    );
    drop(live);
    sqlx::query("DROP TRIGGER suppress_report ON ingestion.canrover_snapshots")
        .execute(&pool)
        .await
        .unwrap();
    let mut resumed = connection(&pool, &mut host, &mapping, &policy);
    resumed.stage_snapshot = None;
    resumed.subscribed(true).await.unwrap();
    for at in [30, 40] {
        let (proof, receipt) = resumed
            .commit(Delivery {
                duplicate: true,
                ..retained(META, &changed, at)
            })
            .await
            .unwrap();
        assert_eq!(receipt, None);
        resumed
            .authorize(&proof, Effect::Settle(META))
            .await
            .unwrap();
    }
    let metadata = read
        .read(&policy, UnixTimeMillis::new(40))
        .await
        .unwrap()
        .metadata
        .unwrap();
    assert_eq!(metadata.received, UnixTimeMillis::new(30));
    assert!(!metadata.advanced);
    assert_eq!(metadata.lists, Vec::<fleetiq_canrover::IdList>::new());
    let reports =
        sqlx::query_scalar!("SELECT count(*) AS \"total!\" FROM ingestion.canrover_snapshots")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(reports, 2);
    assert!(
        sqlx::query!("DELETE FROM ingestion.canrover_snapshots")
            .execute(&pool)
            .await
            .is_err()
    );
}

fn timed(mut bytes: Vec<u8>, millis: u64) -> Vec<u8> {
    // Deterministic CBOR key order places tp before up and the 3-byte keys.
    let index = bytes
        .windows(4)
        .position(|k| k == b"ccfg" || k == b"cdev" || &k[..3] == b"bup")
        .unwrap();
    bytes[0] += 1;
    bytes.splice(
        index..index,
        b"btp\x1b".iter().copied().chain(millis.to_be_bytes()),
    );
    bytes
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn metadata_follows_broker_order_through_a_device_clock_correction(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.stage_snapshot = None;
    live.subscribed(false).await.unwrap();
    let utc = 1_800_000_000_000;
    live.commit(retained(META, &timed(example("meta"), utc), 10))
        .await
        .unwrap();
    live.commit(retained(META, &timed(without_slots(), utc - 5000), 20))
        .await
        .unwrap();
    let metadata = reader(&live)
        .read(&policy, UnixTimeMillis::new(20))
        .await
        .unwrap()
        .metadata
        .unwrap();
    assert_eq!(metadata.published_at_ms, Some(utc - 5000));
    assert_eq!(metadata.lists, Vec::<fleetiq_canrover::IdList>::new());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn empty_state_is_durable_damage_only_on_the_commissioned_topics(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.stage_snapshot = None;
    live.subscribed(false).await.unwrap();
    live.commit(retained(STATUS, &example("birth"), 10))
        .await
        .unwrap();
    assert_eq!(
        live.commit(retained("fms/v1/demo/dev/OTHER/status", &[], 12))
            .await
            .unwrap_err(),
        Rejected
    );
    for topic in [STATUS, META] {
        let (proof, receipt) = live.commit(retained(topic, &[], 20)).await.unwrap();
        assert_eq!(receipt, None);
        assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
        live.authorize(&proof, Effect::Settle(topic)).await.unwrap();
    }
    let alerts = sqlx::query_scalar!(
        r"
        SELECT topic
        FROM ingestion.canrover_quarantine
            JOIN ingestion.canrover_operator_alerts USING (tenant_id, delivery_id)
        WHERE octet_length(payload) = 0
            AND status = 'pending'
        ORDER BY delivery_id
        "
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(alerts, [STATUS, META]);
    let read = reader(&live);
    assert_eq!(
        read.read(&policy, UnixTimeMillis::new(20))
            .await
            .unwrap()
            .received,
        Some(UnixTimeMillis::new(10))
    );
    live.commit(retained(STATUS, &example("hb"), 30))
        .await
        .unwrap();
    assert_eq!(
        read.read(&policy, UnixTimeMillis::new(30))
            .await
            .unwrap()
            .received,
        Some(UnixTimeMillis::new(30))
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn same_second_changes_reconcile_alerts_and_ignore_a_repeated_heartbeat(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.stage_snapshot = None;
    live.subscribed(false).await.unwrap();
    let read = reader(&live);
    let utc = 1_800_000_000_000;
    let mut change = example("change");
    let up = change.windows(3).position(|k| k == b"bup").unwrap();
    change[up + 3] = 3;
    let first = timed(example("hb"), utc);
    let stuck = timed(change.clone(), utc + 1);
    let clear = timed(example("hb"), utc + 2);
    let stepped_stuck = timed(change, utc - 5000);
    let stepped_clear = timed(example("hb"), utc - 10000);
    for (bytes, at, expected, received) in [
        (&first, 10, None, 10),
        (&stuck, 20, Some(20), 20),
        (&first, 30, Some(20), 20),
        (&stuck, 40, Some(20), 20),
        (&clear, 50, None, 50),
        (&clear, 60, None, 50),
        (&stepped_stuck, 70, Some(70), 70),
        (&stepped_clear, 80, None, 80),
    ] {
        live.commit(retained(STATUS, bytes, at)).await.unwrap();
        let state = read
            .read(&policy, UnixTimeMillis::new(at.cast_signed()))
            .await
            .unwrap();
        assert_eq!(state.queue_stuck_since, expected.map(UnixTimeMillis::new));
        assert_eq!(state.received, Some(UnixTimeMillis::new(received)));
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn suspended_assignment_cannot_refresh_or_fence_adapter_evidence(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let session = live.session.as_ref().unwrap();
    let store = PostgresIngestionDiagnostics::new(pool.clone());
    let permit = || live.host.adapter_permit(session).unwrap();
    let adapter = store.begin_canrover_connection(permit()).await.unwrap();
    sqlx::query!("UPDATE metadata.tenants SET is_active = FALSE WHERE tenant_id = 'tenant-a'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        store.begin_canrover_connection(permit()).await,
        Err(MqttAuthorizationError::Denied)
    ));
    assert_eq!(
        adapter.subscribed(permit()).await,
        Err(MqttAuthorizationError::Denied)
    );
    let other = Commissioning::new("lab".into(), vec![]).unwrap();
    assert!(other.adapter_permit(session).is_err());
    live.host.disconnect();
    assert!(live.host.adapter_permit(session).is_err());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn delayed_status_rechecks_the_newer_metadata_boot_after_waiting(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut a = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut b = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut first = connection(&pool, &mut a, &mapping, &policy);
    let mut second = connection(&pool, &mut b, &mapping, &policy);
    first.stage_snapshot = None;
    second.stage_snapshot = None;
    first.subscribed(false).await.unwrap();
    second.subscribed(true).await.unwrap();
    let mut controller = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE ingestion.canrover_snapshots IN SHARE MODE")
        .execute(&mut *controller)
        .await
        .unwrap();
    let holder = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
        .fetch_one(&mut *controller)
        .await
        .unwrap();
    let newer = counters("meta", 2, 1);
    let delayed = example("change");
    tokio::time::timeout(Duration::from_secs(20), async {
        let winner = first.commit(retained(META, &newer, 10));
        let loser = second.commit(retained(STATUS, &delayed, 20));
        tokio::pin!(winner, loser);
        let writer = tokio::select! {
            _result=&mut winner => panic!("metadata bypassed the table lock"),
            pid=blocked(&pool,holder,"relation") => pid,
        };
        tokio::select! {
            _result=&mut winner => panic!("premature metadata result"),
            _result=&mut loser => panic!("premature status result"),
            _pid=blocked(&pool,writer,"advisory") => {}
        }
        controller.commit().await.unwrap();
        let (one, two) = tokio::join!(winner, loser);
        assert_eq!(one.unwrap().1, None);
        assert_eq!(two.unwrap().1, None);
    })
    .await
    .expect("status must wait for metadata on the same device");
    let reports = sqlx::query_scalar!("SELECT topic FROM ingestion.canrover_snapshots")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(reports, [META]);
    let view = reader(&second)
        .read(&policy, UnixTimeMillis::new(21))
        .await
        .unwrap();
    assert_eq!(view.device, DeviceEvidence::Unknown);
    assert_eq!(view.queue_stuck_since, None);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn database_scope_and_wire_evidence_both_constrain_the_projection(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.stage_snapshot = None;
    live.subscribed(false).await.unwrap();
    live.commit(retained(STATUS, &example("hb"), 10))
        .await
        .unwrap();
    let read = reader(&live);
    let insert = async |tenant: &str,
                        offset: i64,
                        heartbeat: Option<i32>,
                        since: Option<i64>,
                        alert: Option<&str>| {
        sqlx::query!(
            r"
            INSERT INTO ingestion.canrover_snapshots (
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
                execution_sha256,
                advanced,
                heartbeat_seconds,
                stuck_since_ms,
                queue_alert)
            SELECT $1,
                device_asset_id,
                channel_id,
                route_revision + $2,
                authority,
                org,
                did,
                topic,
                received_at_ms,
                payload,
                execution_sha256,
                advanced,
                $3,
                $4,
                $5
            FROM ingestion.canrover_snapshots
            ORDER BY evidence_id
            LIMIT 1
            ",
            tenant,
            offset,
            heartbeat,
            since,
            alert
        )
        .execute(&pool)
        .await
    };
    for (tenant, offset, period, alert, constraint) in [
        ("tenant-b", 0, Some(60), None, None),
        ("tenant-a", 1, Some(60), None, None),
        (
            "tenant-a",
            0,
            None,
            None,
            Some("ck_canrover_snapshots_kind"),
        ),
        (
            "tenant-a",
            0,
            Some(60),
            Some("raised"),
            Some("ck_canrover_snapshots_alert"),
        ),
    ] {
        let error = insert(tenant, offset, period, None, alert)
            .await
            .unwrap_err();
        let db = error.as_database_error().unwrap();
        assert_eq!(db.code().as_deref(), Some("23514"));
        assert_eq!(db.constraint(), constraint);
    }
    let at = UnixTimeMillis::new(20);
    assert_eq!(
        read.read(&policy, at).await.unwrap().device,
        DeviceEvidence::Snapshot
    );
    // Values within SQL ranges can still contradict the original status.
    for (period, since) in [(120, None), (60, Some(10))] {
        assert_eq!(
            insert("tenant-a", 0, Some(period), since, None)
                .await
                .unwrap()
                .rows_affected(),
            1
        );
        assert_eq!(read.read(&policy, at).await.unwrap_err(), Rejected);
    }
}
