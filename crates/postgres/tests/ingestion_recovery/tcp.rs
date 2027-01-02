use super::seed_device;
use fleetiq_domain::{AssetId, TenantId, UnixTimeMillis};
use fleetiq_ingestion::{
    ProtocolChannelId,
    tcp_custody::{Proposal, RecordCopy, RecordCustody, RoutePin},
};
use fleetiq_postgres::PostgresRecordCustody;
use fleetiq_protocol_sdk::record_wire::RecordPins;
use sqlx::PgPool;

fn packet(name: &str) -> Vec<u8> {
    let suite: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/delivery.json"
    ))
    .unwrap();
    suite["packets"][name]["hex"]
        .as_str()
        .unwrap()
        .split_whitespace()
        .map(|b| u8::from_str_radix(b, 16).unwrap())
        .collect()
}

fn proposal(revision: u32) -> Proposal {
    Proposal {
        period: Some(0),
        received_at: UnixTimeMillis::new(i64::from(revision)),
        pin: RoutePin {
            channel: ProtocolChannelId::new("bench").unwrap(),
            revision: revision.try_into().unwrap(),
            reader: RecordPins::reviewed(
                "fleet".into(),
                revision.to_string(),
                &revision.to_be_bytes(),
            ),
        },
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn exact_retry_preserves_first_work_and_route(pool: PgPool) {
    seed_device(&pool).await.unwrap();
    let tenant = TenantId::new("tenant-a").unwrap();
    let device = AssetId::new("device-a").unwrap();
    let batch = packet("batch");
    let single = packet("t800");
    let first = RecordCopy::new(&tenant, &device, &batch[14..64]).unwrap();
    let retry = RecordCopy::new(&tenant, &device, &single[14..64]).unwrap();
    assert_eq!(
        first.digest(),
        [
            0xf8, 0xda, 0x26, 0xcd, 0x4f, 0xd0, 0x90, 0xeb, 0xf4, 0xa0, 0x44, 0x4c, 0x50, 0x49,
            0x15, 0xec
        ]
    );
    let store = PostgresRecordCustody::new(pool.clone());
    assert_eq!(store.lookup(first).await.unwrap(), None);
    let winner = store.accept(first, &proposal(1)).await.unwrap();
    let replacement = PostgresRecordCustody::new(pool);
    assert_eq!(
        replacement.lookup(retry).await.unwrap(),
        Some(winner.clone())
    );
    assert_eq!(
        replacement.accept(retry, &proposal(2)).await.unwrap(),
        winner
    );
    assert_eq!(winner.pin, proposal(1).pin);
    assert_eq!(winner.received_at, UnixTimeMillis::new(1));
}

async fn counts(pool: &PgPool) -> (i64, i64) {
    sqlx::query_as(indoc::indoc! { r"
        SELECT (
                SELECT count(*)
                FROM ingestion.tcp_record_copies),
            (
                SELECT count(*)
                FROM ingestion.tcp_pending_interpretations)
        " })
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn identities_positions_and_registration_are_independent(pool: PgPool) {
    seed_scopes(&pool).await;
    let a = TenantId::new("tenant-a").unwrap();
    let b = TenantId::new("tenant-b").unwrap();
    let first = AssetId::new("device-a").unwrap();
    let second = AssetId::new("device-b").unwrap();
    let store = PostgresRecordCustody::new(pool.clone());
    let data = packet("t800");
    let body = &data[14..64];
    let original = RecordCopy::new(&a, &first, body).unwrap();
    let pin = proposal(1);
    let winner = store.accept(original, &pin).await.unwrap();
    for (tenant, device) in [(&b, &first), (&a, &second)] {
        let independent = RecordCopy::new(tenant, device, body).unwrap();
        assert_eq!(store.lookup(independent).await.unwrap(), None);
        assert_ne!(
            store.accept(independent, &pin).await.unwrap().work_id,
            winner.work_id
        );
    }
    let unregistered = RecordCopy::new(&b, &second, body).unwrap();
    assert!(store.accept(unregistered, &pin).await.is_err());
    let mut event = packet("urgent");
    event[22..26].copy_from_slice(&800u32.to_be_bytes());
    let event = RecordCopy::new(&a, &first, &event[14..event.len() - 5]).unwrap();
    assert_eq!(event.identity().queue, 0);
    store.accept(event, &pin).await.unwrap();
    let mut later = body.to_vec();
    later[4..8].copy_from_slice(&43u32.to_be_bytes());
    let rival = RecordCopy::new(&a, &first, &later).unwrap();
    for period in [None, Some(0), Some(44)] {
        assert!(
            store
                .accept(
                    rival,
                    &Proposal {
                        period,
                        ..proposal(2)
                    }
                )
                .await
                .is_err()
        );
    }
    let fresh = store
        .accept(
            rival,
            &Proposal {
                period: Some(43),
                ..proposal(2)
            },
        )
        .await
        .unwrap();
    assert_eq!(fresh.period, 43);
    assert_eq!(store.lookup(original).await.unwrap(), Some(winner));
    assert_eq!(counts(&pool).await, (5, 5));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn digest_hit_requires_full_bytes_and_mutation_is_forbidden(pool: PgPool) {
    seed_device(&pool).await.unwrap();
    let tenant = TenantId::new("tenant-a").unwrap();
    let device = AssetId::new("device-a").unwrap();
    let store = PostgresRecordCustody::new(pool.clone());
    let data = packet("t800");
    let original = RecordCopy::new(&tenant, &device, &data[14..64]).unwrap();
    let winner = store.accept(original, &proposal(1)).await.unwrap();
    let mut different = original.body().to_vec();
    different[49] ^= 1;
    let rival = RecordCopy::new(&tenant, &device, &different).unwrap();
    // Supply the winning digest with a different body to the actual lookup query.
    let digest = original.digest();
    let hit = sqlx::query_file!(
        "src/ingestion/tcp_custody/lookup.sql",
        tenant.as_str(),
        device.as_str(),
        16i16,
        digest.as_slice(),
        rival.body()
    )
    .fetch_optional(&pool)
    .await
    .unwrap();
    assert!(hit.is_none());
    assert_eq!(store.lookup(rival).await.unwrap(), None);
    assert!(store.accept(rival, &proposal(2)).await.is_err());
    for sql in [
        "UPDATE ingestion.tcp_record_copies SET period_boot = 1",
        "DELETE FROM ingestion.tcp_pending_interpretations",
        "UPDATE ingestion.tcp_pending_interpretations SET received_at_ms = 9",
        "DELETE FROM ingestion.tcp_record_copies",
    ] {
        assert!(sqlx::raw_sql(sql).execute(&pool).await.is_err());
    }
    assert_eq!(store.lookup(original).await.unwrap(), Some(winner));
    assert_eq!(counts(&pool).await, (1, 1));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn competing_writers_share_one_winner(pool: PgPool) {
    seed_device(&pool).await.unwrap();
    let tenant = TenantId::new("tenant-a").unwrap();
    let device = AssetId::new("device-a").unwrap();
    let data = packet("t800");
    let copy = RecordCopy::new(&tenant, &device, &data[14..64]).unwrap();
    let store = PostgresRecordCustody::new(pool.clone());
    let a = proposal(1);
    let b = proposal(2);
    let (one, two) = tokio::join!(store.accept(copy, &a), store.accept(copy, &b));
    let winner = one.unwrap();
    assert_eq!(two.unwrap(), winner);
    assert_eq!(
        i64::from(winner.pin.revision.get()),
        winner.received_at.get()
    );
    assert_eq!(counts(&pool).await, (1, 1));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn failure_at_commit_leaves_no_copy_or_work(pool: PgPool) {
    seed_device(&pool).await.unwrap();
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.fail_tcp_commit ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            RAISE EXCEPTION 'synthetic commit failure';
        END
        $$;

        CREATE CONSTRAINT TRIGGER fail_tcp_commit
            AFTER INSERT ON ingestion.tcp_pending_interpretations DEFERRABLE INITIALLY DEFERRED
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.fail_tcp_commit ();
        " })
    .execute(&pool)
    .await
    .unwrap();
    let tenant = TenantId::new("tenant-a").unwrap();
    let device = AssetId::new("device-a").unwrap();
    let data = packet("t800");
    let copy = RecordCopy::new(&tenant, &device, &data[14..64]).unwrap();
    let store = PostgresRecordCustody::new(pool.clone());
    assert!(store.accept(copy, &proposal(1)).await.is_err());
    assert_eq!(counts(&pool).await, (0, 0));
    assert_eq!(store.lookup(copy).await.unwrap(), None);
}

// A deferred trigger parks the server *inside COMMIT*. The waiter is
// cancelled before the server can answer. A retry then waits for the
// database to finish the write and must find the original work.
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn cancellation_during_commit_requires_fresh_proof(pool: PgPool) {
    seed_device(&pool).await.unwrap();
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.park_commit ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            PERFORM pg_advisory_xact_lock(853);
            RETURN NEW;
        END
        $$;

        CREATE CONSTRAINT TRIGGER park_commit
            AFTER INSERT ON ingestion.tcp_pending_interpretations DEFERRABLE INITIALLY DEFERRED
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.park_commit ();
        " })
    .execute(&pool)
    .await
    .unwrap();
    let mut barrier = pool.begin().await.unwrap();
    sqlx::query!("SELECT pg_advisory_xact_lock(853)")
        .execute(&mut *barrier)
        .await
        .unwrap();
    let tenant = TenantId::new("tenant-a").unwrap();
    let device = AssetId::new("device-a").unwrap();
    let data = packet("t800");
    let copy = RecordCopy::new(&tenant, &device, &data[14..64]).unwrap();
    let store = PostgresRecordCustody::new(pool.clone());
    let writer = proposal(1);
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = tokio::net::TcpStream::connect(socket.local_addr().unwrap())
        .await
        .unwrap();
    let (mut host, _) = socket.accept().await.unwrap();
    let disconnect = async {
        use tokio::io::AsyncReadExt;
        loop {
            let blocked = sqlx::query_scalar!(
                r#"
                SELECT EXISTS (
                        SELECT 1
                        FROM pg_locks
                        WHERE locktype = 'advisory'
                            AND NOT granted
                            AND objid = 853
                            AND DATABASE = (
                                SELECT oid
                                FROM pg_database
                                WHERE datname = current_database())) AS "blocked!"
                "#
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            if blocked {
                break;
            }
            tokio::task::yield_now().await;
        }
        drop(client);
        assert_eq!(host.read(&mut [0]).await.unwrap(), 0);
    };
    tokio::select! {
        result = store.accept(copy, &writer) => panic!("commit returned before barrier: {result:?}"),
        result = tokio::time::timeout(std::time::Duration::from_secs(15), disconnect) => result.unwrap(),
    }
    assert_eq!(store.lookup(copy).await.unwrap(), None);
    assert_eq!(counts(&pool).await, (0, 0));
    barrier.commit().await.unwrap();
    let recovered = store.accept(copy, &proposal(2)).await.unwrap();
    assert_eq!(recovered.pin, writer.pin);
    assert_eq!(counts(&pool).await, (1, 1));
}

#[path = "quarantine.rs"]
mod quarantine;

async fn seed_scopes(pool: &PgPool) {
    seed_device(pool).await.unwrap();
    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO metadata.tenants (
            tenant_id)
        VALUES (
            'tenant-b');

        INSERT INTO metadata.asset_type_definitions (
            tenant_id,
            type_id,
            version,
            display_name,
            property_count)
        VALUES (
            'tenant-b',
            'gateway',
            1,
            'Gateway',
            0);

        INSERT INTO metadata.assets (
            tenant_id,
            asset_id,
            type_id,
            type_version,
            display_name)
        VALUES
            (
                'tenant-b',
                'device-a',
                'gateway',
                1,
                'A'),
            (
                'tenant-a',
                'device-b',
                'gateway',
                1,
                'B');

        INSERT INTO metadata.communication_devices (
            tenant_id,
            device_asset_id)
        VALUES
            (
                'tenant-b',
                'device-a'),
            (
                'tenant-a',
                'device-b');
        " })
    .execute(pool)
    .await
    .unwrap();
}
