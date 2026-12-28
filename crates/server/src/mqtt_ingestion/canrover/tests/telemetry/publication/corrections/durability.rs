use super::*;
use fleetiq_ingestion::mqtt::canrover::AdapterPermit;

async fn correct(pool: &PgPool, permit: &AdapterPermit<'_>) -> Result<u32, Failure> {
    normaliser::correct(
        pool,
        permit,
        BOOT,
        2,
        CanroverCorrection::Clock,
        16_384,
        &Unsynced,
    )
    .await
}

async fn revisions(pool: &PgPool) -> (i64, i64, i32) {
    sqlx::query_as(indoc::indoc! {r"
        SELECT (
                SELECT count(*)
                FROM ingestion.canrover_corrections),
            (
                SELECT count(*)
                FROM ingestion.canrover_publications),
            rev
        FROM ingestion.canrover_latest_decoded
        "})
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn missing_cursor_rolls_back_and_concurrent_retries_append_once(pool: PgPool) {
    let (mapping, policy) = provision_sender(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &Unsynced,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    live.commit(input(&estimated(), LIVE, 0, 50)).await.unwrap();
    live.commit(delivery(&witness(), BASE + 100)).await.unwrap();
    let permit = live
        .host
        .adapter_permit(live.session.as_ref().unwrap())
        .unwrap();
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION skip_publication ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            RETURN NULL;
        END
        $$;

        CREATE TRIGGER skip_publication
            BEFORE INSERT ON ingestion.canrover_publications
            FOR EACH ROW
            EXECUTE FUNCTION skip_publication ();
        " })
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(correct(&pool, &permit).await.unwrap_err(), Unavailable);
    assert_eq!(revisions(&pool).await, (0, 1, 1));
    sqlx::query("DROP TRIGGER skip_publication ON ingestion.canrover_publications")
        .execute(&pool)
        .await
        .unwrap();

    let mut controller = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE ingestion.canrover_publications IN SHARE MODE")
        .execute(&mut *controller)
        .await
        .unwrap();
    let holder = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
        .fetch_one(&mut *controller)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        let first = correct(&pool, &permit);
        let retry = correct(&pool, &permit);
        tokio::pin!(first, retry);
        let writer = tokio::select! {
            _result = &mut first => panic!("confirmed without a cursor"),
            pid = blocked(&pool, holder, "relation") => pid,
        };
        tokio::select! {
            _result = &mut first => panic!("confirmed a blocked correction"),
            _result = &mut retry => panic!("missed the competing correction"),
            _pid = blocked(&pool, writer, "advisory") => {}
        }
        assert_eq!(revisions(&pool).await, (0, 1, 1));
        controller.commit().await.unwrap();
        let (one, two) = tokio::join!(first, retry);
        assert_eq!((one.unwrap(), two.unwrap()), (2, 2));
    })
    .await
    .expect("the retry must see the winner after the device lock");
    assert_eq!(revisions(&pool).await, (1, 2, 2));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn immutable_revisions_require_the_original_authorized_device(pool: PgPool) {
    let (mapping, policy) = provision_sender(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &Unsynced,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    live.commit(input(&estimated(), LIVE, 0, 50)).await.unwrap();
    live.commit(delivery(&witness(), BASE + 100)).await.unwrap();
    let permit = live
        .host
        .adapter_permit(live.session.as_ref().unwrap())
        .unwrap();
    let channel = RegisteredIdentityChannel {
        tenant_id: TenantId::new("tenant-b").unwrap(),
        channel_id: mapping.route.route.channel_id.clone(),
        authority: Some(mapping.authority.clone()),
        selection: mapping.route.route.selection.clone().unwrap(),
    };
    seed_second(&pool, &channel).await;
    let claim = DeviceIdentityClaim::new("canrover".into(), "CR1-000017".into()).unwrap();
    let mut second = mapping.clone();
    second.route = PostgresProtocolRoutingRepository::new(pool.clone())
        .resolve(&channel, &claim)
        .await
        .unwrap()
        .unwrap();
    let mut other = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut foreign = connection(&pool, &mut other, &second, &policy);
    foreign.subscribed(true).await.unwrap();
    let denied = foreign
        .host
        .adapter_permit(foreign.session.as_ref().unwrap())
        .unwrap();
    assert_eq!(correct(&pool, &denied).await.unwrap_err(), Rejected);
    assert_eq!(revisions(&pool).await, (0, 1, 1));
    assert_eq!(correct(&pool, &permit).await.unwrap(), 2);
    for invalid in [
        "UPDATE ingestion.canrover_corrections SET rev = 1",
        "DELETE FROM ingestion.canrover_corrections",
    ] {
        let error = sqlx::query(invalid).execute(&pool).await.unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("23514")
        );
    }
    sqlx::query!("UPDATE metadata.tenants SET is_active = FALSE WHERE tenant_id = 'tenant-a'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(correct(&pool, &permit).await.unwrap_err(), Rejected);
    assert_eq!(revisions(&pool).await, (1, 2, 2));
}

fn monotonic_anchor() -> Vec<u8> {
    hex(concat!(
        "aa616219019c6164a3616219019c616d194c9061741b000001a2a7736630",
        "616b6c636c6f636b2e616e63686f72616d194c90626d7463657674627076820100",
        "62737119046a627471a163737263646e6f6e6563736576006373726363646576"
    ))
}

async fn unsupported_witness(pool: PgPool, correction: CanroverCorrection) {
    let (mapping, policy) = provision_sender(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &Unsynced,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let event = monotonic_anchor();
    let raw = estimated();
    let batch = input(&raw, LIVE, 0, 100);
    let anchor = delivery(&event, BASE + 50);
    let (first, next) = if correction == CanroverCorrection::Clock {
        (batch, anchor)
    } else {
        (anchor, batch)
    };
    live.commit(first).await.unwrap();
    live.commit(next).await.unwrap();
    let original = outbox(&pool).await;
    if correction == CanroverCorrection::Clock {
        assert_eq!(original[0]["tq"]["src"], "est");
    } else {
        assert_eq!(original[0]["tq"], json!({"anchor_sequence":1130}));
    }
    let permit = live
        .host
        .adapter_permit(live.session.as_ref().unwrap())
        .unwrap();
    let result = normaliser::correct(&pool, &permit, BOOT, 2, correction, 16_384, &Unsynced).await;
    assert_eq!(result, Err(Rejected));
    assert_eq!(outbox(&pool).await, original);
    assert_eq!(counts(&pool).await, (2, 2, 1, 0));
    assert_eq!(revisions(&pool).await, (0, 1, 1));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn unsupported_witness_cannot_correct_an_estimate(pool: PgPool) {
    unsupported_witness(pool, CanroverCorrection::Clock).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn unsupported_witness_cannot_be_republished_on_a_catalogue_change(pool: PgPool) {
    unsupported_witness(pool, CanroverCorrection::ExampleBatteryV2).await;
}
