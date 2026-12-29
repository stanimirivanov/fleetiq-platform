//! The operational read model observes durable state without claiming process health.
use super::*;
use fleetiq_ingestion::{IngestionDiagnosticsRepository, LiveReplayRepository, ProcessingEvidence};
use fleetiq_postgres::PostgresIngestionDiagnostics;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn diagnostics_distinguish_pending_leased_expired_poisoned_and_empty_decodes(pool: PgPool) {
    let base = seed(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    let mut expected = Vec::new();
    for (index, evidence) in [
        ProcessingEvidence::Queued,
        ProcessingEvidence::Leased,
        ProcessingEvidence::Expired,
        ProcessingEvidence::Poisoned,
        ProcessingEvidence::Decoded,
    ]
    .into_iter()
    .enumerate()
    {
        let mut work = base.clone();
        work.context.session = format!("session-{index}");
        work.message = PendingAcceptedMessage::new(
            AcceptedMessageId::new(format!("message-{index}")).unwrap(),
            base.message.tenant_id().clone(),
            base.message.device_asset_id().clone(),
            base.message.protocol_package().clone(),
            UnixTimeMillis::new(i64::try_from(index).unwrap()),
            base.message.payload().clone(),
        );
        let accepted = repo.enqueue(&work).await.unwrap().unwrap();
        if evidence != ProcessingEvidence::Queued {
            let lease = repo.claim_exact(accepted.message()).await.unwrap().unwrap();
            match evidence {
                ProcessingEvidence::Expired => expire(&pool, &lease).await,
                ProcessingEvidence::Poisoned => assert!(repo.poison(&lease).await.unwrap()),
                ProcessingEvidence::Decoded => {
                    let (batch, state) = ReplayEffects {
                        outputs: vec![],
                        state: vec![1],
                    }
                    .batch(&accepted)
                    .unwrap();
                    assert!(repo.complete(&lease, &batch, &state).await.unwrap());
                }
                _ => {}
            }
        }
        expected.push(evidence);
    }
    let read = PostgresIngestionDiagnostics::new(pool.clone());
    let snapshot = read
        .snapshot(base.message.tenant_id(), base.message.device_asset_id())
        .await
        .unwrap()
        .unwrap();
    expected.reverse();
    assert_eq!(
        snapshot
            .frames
            .iter()
            .map(|f| f.processing)
            .collect::<Vec<_>>(),
        expected
    );
    for frame in &snapshot.frames {
        let exact = read
            .frame(
                base.message.tenant_id(),
                base.message.device_asset_id(),
                &AcceptedMessageId::new(&frame.message_id).unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(exact.as_ref(), Some(frame));
    }
    assert_eq!(snapshot.frames[0].observation_count, Some(0));
    assert!(snapshot.frames.iter().all(|frame| !frame.mqtt_origin));
    assert_eq!(snapshot.frames[1].observation_count, None);
    assert_eq!(snapshot.sources, []);
    let foreign = read
        .snapshot(
            &TenantId::new("tenant-b").unwrap(),
            base.message.device_asset_id(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(foreign.frames, []);
    assert!(
        read.snapshot(base.message.tenant_id(), &AssetId::new("missing").unwrap())
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn diagnostics_bound_history_output_prefixes_and_distinct_source_coverage(pool: PgPool) {
    let work = seed(&pool).await;
    // Realistic log cardinality: 5,000 receipts and 1,200 decoded positions per
    // selected frame. Handwritten fixture SQL is not production persistence.
    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO ingestion.accepted_messages (
            tenant_id,
            message_id,
            device_asset_id,
            protocol_package_id,
            protocol_package_version,
            received_at_ms,
            payload)
        SELECT 'tenant-a',
            'sample-' || n,
            'device-a',
            'fixture.custom',
            '1',
            n,
            'private-wire'::bytea
        FROM generate_series(1, 5000) n;

        INSERT INTO ingestion.decoded_message_results (
            tenant_id,
            message_id,
            protocol_package_id,
            protocol_package_version,
            observation_count)
        SELECT 'tenant-a',
            'sample-' || n,
            'fixture.custom',
            '1',
            1200
        FROM generate_series(4937, 5000) n;

        INSERT INTO ingestion.decoded_observations (
            tenant_id,
            message_id,
            protocol_package_id,
            protocol_package_version,
            output_index,
            endpoint_id,
            signal_id,
            value_kind,
            value_text,
            quality)
        SELECT 'tenant-a',
            'sample-' || n,
            'fixture.custom',
            '1',
            p,
            'main',
            'signal-' || n || '-' || p,
            'text',
            'private-value',
            'good'
        FROM generate_series(4937, 5000) n
            CROSS JOIN generate_series(0, 1199) p;
        " })
    .execute(&pool)
    .await
    .unwrap();
    let read = PostgresIngestionDiagnostics::new(pool.clone());
    let snapshot = read
        .snapshot(work.message.tenant_id(), work.message.device_asset_id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.frames.len(), 64);
    assert_eq!(snapshot.sources.len(), 128);
    assert!(
        snapshot.frames_truncated && snapshot.observations_truncated && snapshot.sources_truncated
    );
    assert_eq!(snapshot.frames.first().unwrap().received_at_ms, 5000);
    assert_eq!(snapshot.frames.last().unwrap().received_at_ms, 4937);
    for source in &snapshot.sources {
        let position = source
            .signal_id
            .rsplit('-')
            .next()
            .unwrap()
            .parse::<usize>()
            .unwrap();
        assert!(position < 64, "source outside inspected prefix");
        assert_eq!(source.package_id, "fixture.custom");
    }
    let second = read
        .snapshot(work.message.tenant_id(), work.message.device_asset_id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.frames, second.frames);
    assert_eq!(snapshot.sources, second.sources);
    // The matching ordered index supports a bounded seek, not a historical sort.
    sqlx::query!("ANALYZE ingestion.accepted_messages")
        .execute(&pool)
        .await
        .unwrap();
    let plan = sqlx::query_scalar::<_, String>(indoc::indoc! { r"
        EXPLAIN
        SELECT message_id
        FROM ingestion.accepted_messages
        WHERE tenant_id = 'tenant-a'
            AND device_asset_id = 'device-a'
        ORDER BY received_at_ms DESC,
            message_id DESC
        LIMIT 65
        " })
    .fetch_all(&pool)
    .await
    .unwrap()
    .join("\n");
    assert!(
        plan.contains("ix_accepted_messages_device_recent"),
        "{plan}"
    );
    assert!(!plan.contains("Sort"), "{plan}");
    let exact = sqlx::query_scalar::<_, String>(indoc::indoc! { r"
        EXPLAIN
        SELECT received_at_ms
        FROM ingestion.accepted_messages
        WHERE tenant_id = 'tenant-a'
            AND message_id = 'sample-1'
            AND device_asset_id = 'device-a'
        " })
    .fetch_all(&pool)
    .await
    .unwrap()
    .join("\n");
    // Both the primary key and the decoder reference index can serve this seek.
    assert!(
        exact.lines().any(|line| line.contains("Index Cond:")
            && line.contains("tenant_id =")
            && line.contains("message_id =")),
        "{exact}"
    );
    assert!(
        !exact.contains("Seq Scan") && !exact.contains("Sort"),
        "{exact}"
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn diagnostics_keep_colliding_tenant_message_ids_separate_and_deduplicate_sources(
    pool: PgPool,
) {
    let work = seed(&pool).await;
    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO metadata.assets (
            tenant_id,
            asset_id,
            type_id,
            type_version,
            display_name)
        VALUES (
            'tenant-a',
            'device-b',
            'equipment',
            1,
            'Other device');

        INSERT INTO metadata.communication_devices (
            tenant_id,
            device_asset_id)
        VALUES (
            'tenant-a',
            'device-b');

        INSERT INTO ingestion.accepted_messages (
            tenant_id,
            message_id,
            device_asset_id,
            protocol_package_id,
            protocol_package_version,
            received_at_ms,
            payload)
        VALUES
            (
                'tenant-a',
                'shared-1',
                'device-a',
                'fixture.custom',
                '1',
                1,
                'wire-a' ::bytea),
            (
                'tenant-a',
                'shared-2',
                'device-a',
                'fixture.custom',
                '1',
                2,
                'wire-a' ::bytea),
            (
                'tenant-a',
                'raw-only',
                'device-a',
                'fixture.custom',
                '1',
                3,
                'wire-a' ::bytea),
            (
                'tenant-b',
                'shared-1',
                'device-a',
                'fixture.custom',
                '1',
                9999,
                'wire-b' ::bytea);

        INSERT INTO ingestion.decoded_message_results (
            tenant_id,
            message_id,
            protocol_package_id,
            protocol_package_version,
            observation_count)
        VALUES
            (
                'tenant-a',
                'shared-1',
                'fixture.custom',
                '1',
                1),
            (
                'tenant-a',
                'shared-2',
                'fixture.custom',
                '1',
                1),
            (
                'tenant-b',
                'shared-1',
                'fixture.custom',
                '1',
                1);

        INSERT INTO ingestion.decoded_observations (
            tenant_id,
            message_id,
            protocol_package_id,
            protocol_package_version,
            output_index,
            endpoint_id,
            signal_id,
            value_kind,
            value_text,
            quality)
        VALUES
            (
                'tenant-a',
                'shared-1',
                'fixture.custom',
                '1',
                0,
                'main',
                'battery',
                'text',
                'private-a',
                'good'),
            (
                'tenant-a',
                'shared-2',
                'fixture.custom',
                '1',
                0,
                'main',
                'battery',
                'text',
                'private-a',
                'good'),
            (
                'tenant-b',
                'shared-1',
                'fixture.custom',
                '1',
                0,
                'foreign',
                'foreign-signal',
                'text',
                'private-b',
                'good');
        " })
    .execute(&pool)
    .await
    .unwrap();
    let read = PostgresIngestionDiagnostics::new(pool);
    let id = AcceptedMessageId::new("shared-1").unwrap();
    let device = work.message.device_asset_id();
    for (tenant, time) in [("tenant-a", 1), ("tenant-b", 9999)] {
        let frame = read
            .frame(&TenantId::new(tenant).unwrap(), device, &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame.received_at_ms, time);
        assert_eq!(frame.observation_count, Some(1));
    }
    assert!(
        read.frame(
            work.message.tenant_id(),
            &AssetId::new("device-b").unwrap(),
            &id
        )
        .await
        .unwrap()
        .is_none()
    );
    let snapshot = read
        .snapshot(work.message.tenant_id(), work.message.device_asset_id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.frames.len(), 3);
    assert_eq!(snapshot.frames[0].message_id, "raw-only");
    assert_eq!(snapshot.frames[0].processing, ProcessingEvidence::Accepted);
    assert_eq!(snapshot.sources.len(), 1);
    assert_eq!(snapshot.sources[0].endpoint_id, "main");
    assert_eq!(snapshot.sources[0].signal_id, "battery");
    assert!(
        !snapshot.frames_truncated
            && !snapshot.observations_truncated
            && !snapshot.sources_truncated
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn diagnostics_do_not_hide_pending_or_poisoned_replay_behind_a_legacy_decode_marker(
    pool: PgPool,
) {
    let work = seed(&pool).await;
    let replay = PostgresReplayRepository::new(pool.clone());
    let accepted = replay.enqueue(&work).await.unwrap().unwrap();
    // The older decoded-log port can have persisted output before stateful
    // replay/checkpoint processing. This is valid durable evidence, not proof
    // that the newly queued worker turn has completed.
    sqlx::query!(
        r"
        INSERT INTO ingestion.decoded_message_results (
            tenant_id,
            message_id,
            protocol_package_id,
            protocol_package_version,
            observation_count)
        VALUES (
            'tenant-a',
            'message-1',
            'fixture.custom',
            '1',
            0)
        "
    )
    .execute(&pool)
    .await
    .unwrap();
    let read = PostgresIngestionDiagnostics::new(pool);
    let queued = read
        .snapshot(work.message.tenant_id(), work.message.device_asset_id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(queued.frames[0].processing, ProcessingEvidence::Queued);
    assert_eq!(queued.frames[0].observation_count, Some(0));
    let lease = replay
        .claim_exact(accepted.message())
        .await
        .unwrap()
        .unwrap();
    assert!(replay.poison(&lease).await.unwrap());
    let poisoned = read
        .snapshot(work.message.tenant_id(), work.message.device_asset_id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(poisoned.frames[0].processing, ProcessingEvidence::Poisoned);
    assert_eq!(poisoned.frames[0].observation_count, Some(0));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn mqtt_observations_are_fenced_per_device_and_expire(pool: PgPool) {
    use fleetiq_ingestion::MqttConnectionState::{Connected, Connecting, Disconnected, Subscribed};
    let (a, b) = mqtt_fixture::overlapping_bindings(&pool).await;
    let read = PostgresIngestionDiagnostics::new(pool);
    let route = &a.fields().route.route;
    let snapshot = || read.snapshot(&route.tenant_id, &route.device_asset_id);
    assert_eq!(snapshot().await.unwrap().unwrap().mqtt, None);
    let first = read.begin_mqtt_connection(&a).await.unwrap();
    let attempt = snapshot().await.unwrap().unwrap().mqtt.unwrap();
    assert_eq!(attempt.state(), Connecting);
    first.observe(Connected).await.unwrap();
    assert_eq!(
        snapshot().await.unwrap().unwrap().mqtt.unwrap().state(),
        Connected
    );
    first.observe(Subscribed).await.unwrap();
    let ready = snapshot().await.unwrap().unwrap().mqtt.unwrap();
    assert_eq!(ready.generation(), attempt.generation());
    assert_eq!(ready.state(), Subscribed);
    assert!(!ready.is_fresh(ready.observed_at_ms() - 1));
    assert!(ready.is_fresh(ready.observed_at_ms()));
    assert!(ready.is_fresh(ready.observed_at_ms() + 59_999));
    assert!(!ready.is_fresh(ready.observed_at_ms() + 60_000));
    let second = read.begin_mqtt_connection(&a).await.unwrap();
    second.observe(Connected).await.unwrap();
    first.observe(Disconnected).await.unwrap();
    let other = &b.fields().route.route;
    assert_eq!(
        read.snapshot(&other.tenant_id, &other.device_asset_id)
            .await
            .unwrap()
            .unwrap()
            .mqtt,
        None
    );
    read.begin_mqtt_connection(&b).await.unwrap();
    let resumed = snapshot().await.unwrap().unwrap().mqtt.unwrap();
    assert_eq!(resumed.state(), Connected);
    assert!(resumed.generation() > ready.generation());
    second.observe(Disconnected).await.unwrap();
    second.observe(Subscribed).await.unwrap();
    assert_eq!(
        snapshot().await.unwrap().unwrap().mqtt.unwrap().state(),
        Disconnected
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn mqtt_first_receipt_and_stalled_replay_do_not_refresh_the_subscriber(pool: PgPool) {
    use fleetiq_ingestion::MqttConnectionState::Subscribed;
    let binding = mqtt_fixture::binding(&pool).await;
    let route = &binding.fields().route.route;
    let read = PostgresIngestionDiagnostics::new(pool.clone());
    let snapshot = || read.snapshot(&route.tenant_id, &route.device_asset_id);
    let worker = PostgresReplayRepository::new(pool.clone());
    worker
        .accept_mqtt(&binding, mqtt::A, UnixTimeMillis::new(1000))
        .await
        .unwrap()
        .unwrap();
    let accepted = snapshot().await.unwrap().unwrap();
    assert_eq!(accepted.mqtt, None);
    assert_eq!(accepted.frames.len(), 1);
    assert!(accepted.frames[0].mqtt_origin);
    assert_eq!(accepted.frames[0].processing, ProcessingEvidence::Queued);
    let connection = read.begin_mqtt_connection(&binding).await.unwrap();
    connection.observe(Subscribed).await.unwrap();
    let ready = snapshot().await.unwrap().unwrap().mqtt.unwrap();
    assert_eq!(ready.state(), Subscribed);
    let lease = worker.claim().await.unwrap().unwrap();
    expire(&pool, &lease).await;
    worker
        .accept_mqtt(&binding, mqtt::A, UnixTimeMillis::new(2000))
        .await
        .unwrap()
        .unwrap();
    let stalled = snapshot().await.unwrap().unwrap();
    assert_eq!(stalled.mqtt, Some(ready));
    assert_eq!(stalled.frames.len(), 1);
    assert_eq!(stalled.frames[0].received_at_ms, 1000);
    assert_eq!(stalled.frames[0].processing, ProcessingEvidence::Expired);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn mqtt_evidence_constraints_reject_invalid_or_cross_tenant_observations(pool: PgPool) {
    seed_replay(&pool, &["tenant-a"]).await;
    sqlx::query("INSERT INTO metadata.tenants ( tenant_id) VALUES ( 'tenant-b')")
        .execute(&pool)
        .await
        .unwrap();
    for (tenant, generation, state, time, constraint) in [
        (
            "tenant-a",
            0_i64,
            "connected",
            "epoch",
            "ck_mqtt_subscriber_evidence_generation",
        ),
        (
            "tenant-a",
            -1,
            "connected",
            "epoch",
            "ck_mqtt_subscriber_evidence_generation",
        ),
        (
            "tenant-a",
            1,
            "online",
            "epoch",
            "ck_mqtt_subscriber_evidence_state",
        ),
        (
            "tenant-a",
            1,
            "connected",
            "infinity",
            "ck_mqtt_subscriber_evidence_clock",
        ),
        (
            "tenant-a",
            1,
            "connected",
            "-infinity",
            "ck_mqtt_subscriber_evidence_clock",
        ),
        (
            "tenant-b",
            1,
            "connected",
            "epoch",
            "fk_mqtt_subscriber_evidence_device",
        ),
    ] {
        let error = sqlx::query(indoc::indoc! { r"
            INSERT INTO ingestion.mqtt_subscriber_evidence (
                tenant_id,
                device_asset_id,
                generation,
                state,
                observed_at)
            VALUES (
                $1,
                'device-a',
                $2,
                $3,
                $4 ::text::timestamptz)
            " })
        .bind(tenant)
        .bind(generation)
        .bind(state)
        .bind(time)
        .execute(&pool)
        .await
        .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().constraint(),
            Some(constraint)
        );
    }
}
