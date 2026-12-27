//! Exercise the database guards independently of guest and host validation.
use super::*;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn database_rejects_duplicate_activation_ids_in_one_list(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    live.commit(status(&heartbeat(2, 1132, true)))
        .await
        .unwrap();
    for (ids, keys, buses) in [
        (
            vec![1131_i64, 1131],
            vec!["can.bus_off", "can.bus_off"],
            vec![0_i16, 0],
        ),
        (vec![1131], vec!["device.boot"], vec![0]),
    ] {
        let error = sqlx::query!(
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
                alarm_boot,
                event_next,
                alarm_ids,
                alarm_keys,
                alarm_buses)
            SELECT tenant_id,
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
                alarm_boot,
                event_next,
                $1,
                $2,
                $3
            FROM ingestion.canrover_snapshots
            ",
            &ids,
            &keys as &[&str],
            &buses,
        )
        .execute(&pool)
        .await
        .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().constraint(),
            Some("ck_canrover_snapshot_alarms")
        );
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn an_alarm_result_requires_its_e_input_and_a_possible_activation_sequence(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.records = Records::Application;
    live.subscribed(false).await.unwrap();
    let active = vector("E2-alarm", "publish_cbor_hex");
    let diag = vector("T5-diagnostics", "publish_cbor_hex");
    live.commit(alarm(&active)).await.unwrap();
    live.commit(Delivery {
        topic: "fms/v1/demo/dev/CR1-000017/diag",
        ..delivery(&diag, 110)
    })
    .await
    .unwrap();
    for (ring, id, key, bus, event) in [
        ("t", Some(1131_i64), Some("can.bus_off"), Some(0_i16), None),
        ("e", Some(1132), Some("can.bus_off"), Some(0), None),
        ("e", None, None, None, Some("queue.error")),
        ("e", Some(1131), Some("queue.error"), Some(0), None),
    ] {
        let mut tx = pool.begin().await.unwrap();
        let error = sqlx::query!(
            r"
            INSERT INTO ingestion.canrover_application_results (
                tenant_id,
                message_id,
                generation,
                clock_source,
                source_ms,
                source_slot,
                severity,
                alarm_key,
                alarm_id,
                alarm_bus,
                event_key)
            SELECT tenant_id,
                message_id,
                1,
                'none',
                1000,
                'dev',
                3,
                $3,
                $2,
                $4,
                $5
            FROM ingestion.canrover_application_inputs
            WHERE tenant_id = 'tenant-a'
                AND ring = $1
            ",
            ring,
            id,
            key,
            bus,
            event
        )
        .execute(&mut *tx)
        .await
        .unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("23514")
        );
        tx.rollback().await.unwrap();
    }
}

// Each synthetic commissioning is independent. Even identical registered
// coordinates in separate tenants must never share progress or a frontier.
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn tenant_boundaries_cover_work_history_and_status(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let active = vector("E2-alarm", "publish_cbor_hex");
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.records = Records::Application;
    live.subscribed(false).await.unwrap();
    live.commit(alarm(&active)).await.unwrap();
    let mut second = mapping.clone();
    let tenant = TenantId::new("tenant-b").unwrap();
    let channel = RegisteredIdentityChannel {
        tenant_id: tenant.clone(),
        channel_id: mapping.route.route.channel_id.clone(),
        authority: Some(mapping.authority.clone()),
        selection: mapping.route.route.selection.clone().unwrap(),
    };
    seed_second(&pool, &channel).await;
    let claim = DeviceIdentityClaim::new("canrover".into(), "CR1-000017".into()).unwrap();
    second.route = PostgresProtocolRoutingRepository::new(pool.clone())
        .resolve(&channel, &claim)
        .await
        .unwrap()
        .unwrap();
    let mut other = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut peer = connection(&pool, &mut other, &second, &policy);
    peer.records = Records::Application;
    peer.stage_snapshot = None;
    peer.subscribed(false).await.unwrap();
    peer.commit(alarm(&active)).await.unwrap();
    let app = restart(&pool).await;
    assert!(app.consume_one().await.unwrap());
    assert!(!app.consume_one().await.unwrap());
    let other_app = CanroverConsumer::open((*pool.connect_options()).clone(), tenant)
        .await
        .unwrap();
    assert!(other_app.consume_one().await.unwrap());
    let other_current = async || {
        sqlx::query_scalar!(
            r#"
        SELECT count(*) AS "count!"
        FROM ingestion.canrover_current_device_alarms
        WHERE tenant_id = 'tenant-b'
        "#
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(other_current().await, 1);
    peer.commit(status(&heartbeat(4, 1133, false)))
        .await
        .unwrap();
    assert_eq!(other_current().await, 0);
    peer.commit(alarm(CLEAR)).await.unwrap();
    assert!(other_app.consume_one().await.unwrap());
    assert!(!other_app.consume_one().await.unwrap());
    assert_eq!(other_current().await, 0);
    assert_eq!(timeline(&pool).await, [TRANSITIONS[0]]);
    assert_eq!(current(&pool).await, [("CR1-000017".into(), 412, 1131)]);
}

async fn seed_second(pool: &PgPool, channel: &RegisteredIdentityChannel) {
    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO metadata.asset_type_definitions (
            tenant_id,
            type_id,
            version,
            display_name,
            property_count)
        VALUES (
            'tenant-b',
            'equipment',
            1,
            'Equipment',
            0);

        INSERT INTO metadata.assets (
            tenant_id,
            asset_id,
            type_id,
            type_version,
            display_name)
        VALUES (
            'tenant-b',
            'device-a',
            'equipment',
            1,
            'Device');

        INSERT INTO metadata.communication_devices (
            tenant_id,
            device_asset_id)
        VALUES (
            'tenant-b',
            'device-a');

        INSERT INTO metadata.asset_external_identifiers (
            tenant_id,
            asset_id,
            identifier_kind,
            authority,
            identifier_value)
        VALUES (
            'tenant-b',
            'device-a',
            'canrover',
            'lab',
            'CR1-000017');
    " })
    .execute(pool)
    .await
    .unwrap();
    let artifact = ProtocolArtifact::new(ARTIFACT.into()).unwrap();
    crate::tcp_ingestion::register_guest(pool, channel, &artifact).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn changing_the_recovered_alarm_kind_prevents_custody_and_receipt(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.records = Records::Application;
    live.subscribed(false).await.unwrap();
    // A recovery has no outer event/diagnostic/alarm discriminator. Force
    // the opposite projection while preserving all original bytes.
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.change_kind ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            NEW.device_alarm := FALSE;
            RETURN NEW;
        END
        $$;

        CREATE TRIGGER change_kind
            BEFORE INSERT ON ingestion.canrover_events
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.change_kind ();
    " })
    .execute(&pool)
    .await
    .unwrap();
    let wrapped = wrap_activation(&vector("E2-alarm", "digest_input_hex"));
    let recovered = || Delivery {
        topic: RECOVER,
        ..alarm(&wrapped)
    };
    assert_eq!(live.commit(recovered()).await.unwrap_err(), Rejected);
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
    sqlx::query!("DROP TRIGGER change_kind ON ingestion.canrover_events")
        .execute(&pool)
        .await
        .unwrap();
    assert!(live.commit(recovered()).await.unwrap().1.is_some());
    assert!(restart(&pool).await.consume_one().await.unwrap());
    assert_eq!(timeline(&pool).await, [TRANSITIONS[0]]);
}
