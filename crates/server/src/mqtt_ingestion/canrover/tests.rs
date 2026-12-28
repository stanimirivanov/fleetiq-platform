//! Real SQL transactions at the subscriber callback boundary. The controlled
//! child result is the empty turn from the independent process-output suite.
use super::*;
use fleetiq_domain::{ExternalIdentifierAuthority, TenantId, UnixTimeMillis};
use fleetiq_ingestion::{
    AcceptedMessageLog, PendingAcceptedMessage, ProtocolAdmissionWorld, ProtocolArtifact,
    ProtocolChannelId, ProtocolPackageRelease, ProtocolRouteSelection, ProtocolRoutingRepository,
    RegisteredIdentityChannel,
    mqtt::canrover::{Access, Grant, Peer},
};
use fleetiq_protocol_sdk::{
    DeviceIdentityClaim,
    live_wire::{LiveRequest, LiveResponse, LiveTurn},
    replay_wire::replay_fingerprint,
};
use fleetiq_telemetry::{
    AcceptedMessageId, AcceptedPayload, ProtocolPackageId, ProtocolPackageRef,
    ProtocolPackageVersion,
};
use sqlx::PgPool;
use std::time::{Duration, UNIX_EPOCH};

const EVENT: &str = "fms/v1/demo/dev/CR1-000017/evt";
const ACK: &str = "fms/v1/demo/dev/CR1-000017/ack";
const ARTIFACT: &[u8] = b"synthetic-boot-component";

struct EmptyTurn;
impl BootTurn for EmptyTurn {
    fn execute(
        &self,
        release: &ProtocolPackageRelease,
        payload: &[u8],
    ) -> impl Future<Output = Result<(LiveRequest, LiveDisposition), Failure>> {
        let request = LiveRequest {
            policy: 1,
            execution: replay_fingerprint(),
            package_id: release.package().id().as_str().into(),
            package_version: release.package().version().as_str().into(),
            artifact: ARTIFACT.into(),
            unread: payload.into(),
            identify: false,
            state: vec![],
        };
        let response = LiveResponse {
            execution: replay_fingerprint(),
            turn: Some(LiveTurn {
                consumed: payload.len(),
                identity: None,
                outputs: vec![],
                state: vec![],
                replies: vec![],
            }),
        };
        std::future::ready(Ok((request, LiveDisposition::Processed(response))))
    }
}

fn hex(field: &str) -> Vec<u8> {
    let (pairs, rest) = field.as_bytes().as_chunks::<2>();
    assert_eq!(rest, b"");
    pairs
        .iter()
        .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
        .collect()
}

fn boot(field: &str) -> Vec<u8> {
    vector("E1-boot", field)
}

fn vector(name: &str, field: &str) -> Vec<u8> {
    let vectors: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../contracts/mqtt/canrover/v1/canrover-receipt-v1-vectors.json"
    ))
    .unwrap();
    let record = vectors["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .unwrap();
    hex(record[field].as_str().unwrap())
}

fn delivery(payload: &[u8], millis: u64) -> Delivery<'_> {
    Delivery {
        topic: EVENT,
        qos: 1,
        retained: false,
        duplicate: false,
        payload,
        received: UNIX_EPOCH + Duration::from_millis(millis),
    }
}

async fn provision(pool: &PgPool) -> (Mapping, BrokerPolicy) {
    provision_package(pool, "canrover.fms").await
}

async fn provision_package(pool: &PgPool, package: &str) -> (Mapping, BrokerPolicy) {
    provision_artifact(pool, package, ARTIFACT.to_vec()).await
}

async fn provision_artifact(
    pool: &PgPool,
    package: &str,
    bytes: Vec<u8>,
) -> (Mapping, BrokerPolicy) {
    let authority = ExternalIdentifierAuthority::new("lab").unwrap();
    let channel = RegisteredIdentityChannel {
        tenant_id: TenantId::new("tenant-a").unwrap(),
        channel_id: ProtocolChannelId::new("fms-lab").unwrap(),
        authority: Some(authority.clone()),
        selection: ProtocolRouteSelection {
            world: ProtocolAdmissionWorld::Identity,
            package: ProtocolPackageRef::new(
                ProtocolPackageId::new(package).unwrap(),
                ProtocolPackageVersion::new("1").unwrap(),
            ),
        },
    };
    let artifact = ProtocolArtifact::new(bytes).unwrap();
    crate::tcp_ingestion::seed_guest(pool, &channel, &artifact, "canrover", "CR1-000017").await;
    let claim = DeviceIdentityClaim::new("canrover".into(), "CR1-000017".into()).unwrap();
    let route = PostgresProtocolRoutingRepository::new(pool.clone())
        .resolve(&channel, &claim)
        .await
        .unwrap()
        .unwrap();
    let device = Peer {
        principal: "sender".into(),
        client_id: "CR1-000017".into(),
    };
    let normaliser = Peer {
        principal: "receiver".into(),
        client_id: "normaliser".into(),
    };
    let mut grants = vec![
        Grant {
            peer: device.clone(),
            access: Access::Receive,
            topic: ACK.into(),
        },
        Grant {
            peer: normaliser.clone(),
            access: Access::Publish,
            topic: ACK.into(),
        },
    ];
    for suffix in [
        "status", "meta", "tlm/live", "tlm/hist", "evt", "alm", "diag", "recover",
    ] {
        let topic = format!("fms/v1/demo/dev/CR1-000017/{suffix}");
        grants.push(Grant {
            peer: device.clone(),
            access: Access::Publish,
            topic: topic.clone(),
        });
        grants.push(Grant {
            peer: normaliser.clone(),
            access: Access::Receive,
            topic,
        });
    }
    (
        Mapping {
            org: "demo".into(),
            device,
            normaliser,
            authority,
            route,
            norm: std::collections::BTreeSet::new(),
        },
        BrokerPolicy {
            broker: "lab".into(),
            grants,
        },
    )
}

async fn application_connection<'a>(
    pool: &PgPool,
    host: &'a mut Commissioning,
    mapping: &'a Mapping,
    policy: &'a BrokerPolicy,
) -> Connection<
    'a,
    EmptyTurn,
    impl AsyncFnMut(&mut PgConnection, Delivery<'_>) -> Result<(), Failure>,
> {
    let mut live = connection(pool, host, mapping, policy);
    live.records = Records::Application;
    live.stage_snapshot = None;
    live.subscribed(false).await.unwrap();
    live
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

fn connection<'a>(
    pool: &PgPool,
    host: &'a mut Commissioning,
    mapping: &'a Mapping,
    policy: &'a BrokerPolicy,
) -> Connection<
    'a,
    EmptyTurn,
    impl AsyncFnMut(&mut PgConnection, Delivery<'_>) -> Result<(), Failure>,
> {
    with_snapshots(pool, host, mapping, policy, reject_snapshot)
}

fn with_snapshots<'a, S>(
    pool: &PgPool,
    host: &'a mut Commissioning,
    mapping: &'a Mapping,
    policy: &'a BrokerPolicy,
    stage_snapshot: S,
) -> Connection<'a, EmptyTurn, S> {
    with_worker(pool, host, mapping, policy, stage_snapshot, &EmptyTurn)
}

fn with_worker<'a, S, E>(
    pool: &PgPool,
    host: &'a mut Commissioning,
    mapping: &'a Mapping,
    policy: &'a BrokerPolicy,
    stage_snapshot: S,
    execution: &'a E,
) -> Connection<'a, E, S> {
    Connection {
        records: Records::Boot,
        stage_snapshot: Some(stage_snapshot),
        seen: super::state::Seen::default(),
        adapter: None,
        pool: pool.clone(),
        routing: Routing::new(PostgresProtocolRoutingRepository::new(pool.clone())),
        host,
        mapping,
        policy,
        max_payload: 1400,
        subscriber: Identity {
            broker: "lab",
            peer: &mapping.normaliser,
            tenant: &mapping.route.route.tenant_id,
            channel: &mapping.route.route.channel_id,
        },
        execution,
        session: None,
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn only_a_complete_commit_returns_the_pinned_boot_receipt(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let frame = boot("publish_cbor_hex");
    let (proof, receipt) = live.commit(delivery(&frame, 100)).await.unwrap();
    assert_winner(&pool, &frame).await;
    assert_eq!(receipt.unwrap(), expected_ack());
    live.authorize(&proof, Effect::Receipt(ACK)).await.unwrap();
    live.authorize(&proof, Effect::Settle(EVENT)).await.unwrap();
}

fn expected_ack() -> Vec<u8> {
    hex(concat!(
        "a3626d746361636b6270768201006461636b738185616519019c19046968616363657074656450",
        "5becc32e691fe8edfcb53cc772ad56d8",
    ))
}

async fn counts(pool: &PgPool) -> (i64, i64, i64, i64) {
    let n = sqlx::query!(
        r#"
        SELECT (
                SELECT count(*)
                FROM ingestion.accepted_messages) AS "frames!",
            (
                SELECT count(*)
                FROM ingestion.canrover_events) AS "events!",
            (
                SELECT count(*)
                FROM ingestion.canrover_application_work) AS "work!",
            (
                SELECT count(*)
                FROM ingestion.replay_work) AS "replays!"
        "#
    )
    .fetch_one(pool)
    .await
    .unwrap();
    (n.frames, n.events, n.work, n.replays)
}

async fn assert_winner(pool: &PgPool, frame: &[u8]) {
    assert_eq!(counts(pool).await, (1, 1, 1, 0));
    let row = sqlx::query!(
        r"
        SELECT m.received_at_ms,
            m.payload,
            e.stable_bytes,
            e.execution_sha256,
            e.topic,
            e.qos,
            e.history,
            e.route_revision,
            e.outcome,
            w.status
        FROM ingestion.accepted_messages m
            JOIN ingestion.canrover_events e USING (tenant_id, message_id)
            JOIN ingestion.canrover_application_work w USING (tenant_id, message_id)
        WHERE m.tenant_id = 'tenant-a'
            AND m.device_asset_id = 'device-a'
        "
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(row.received_at_ms, 100);
    assert_eq!(row.payload, frame);
    assert_eq!(row.stable_bytes, boot("digest_input_hex"));
    assert_eq!(row.execution_sha256, replay_fingerprint());
    assert_eq!(row.topic, EVENT);
    assert_eq!(row.qos, 1);
    assert!(!row.history);
    assert_eq!(row.route_revision, 1);
    assert_eq!(row.outcome, "accepted");
    assert_eq!(row.status, "pending");
}

fn journal_replay() -> Vec<u8> {
    let mut bytes = boot("publish_cbor_hex");
    let tp = bytes.windows(3).position(|s| s == b"btp").unwrap();
    bytes[tp + 11] += 1;
    let k = bytes.windows(2).position(|s| s == b"ak").unwrap();
    bytes.splice(k..k, *b"ah\xf5");
    bytes[0] = 0xac;
    bytes
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn lost_receipt_requires_a_new_authorized_delivery(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut first = connection(&pool, &mut host, &mapping, &policy);
    first.subscribed(false).await.unwrap();
    let frame = boot("publish_cbor_hex");
    let (stale, lost) = first.commit(delivery(&frame, 100)).await.unwrap();
    drop(first);
    assert_winner(&pool, &frame).await;

    let mut retry = connection(&pool, &mut host, &mapping, &policy);
    retry.subscribed(true).await.unwrap();
    for effect in [Effect::Receipt(ACK), Effect::Settle(EVENT)] {
        assert!(retry.authorize(&stale, effect).await.is_err());
    }
    let journal = journal_replay();
    let (proof, receipt) = retry
        .commit(Delivery {
            duplicate: true,
            ..delivery(&journal, 200)
        })
        .await
        .unwrap();
    assert_eq!(receipt, lost);
    assert_eq!(receipt.unwrap(), expected_ack());
    assert!(
        retry
            .authorize(&proof, Effect::Receipt(EVENT))
            .await
            .is_err()
    );
    retry.authorize(&proof, Effect::Receipt(ACK)).await.unwrap();
    sqlx::query!("UPDATE metadata.tenants SET is_active = FALSE WHERE tenant_id = 'tenant-a'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        retry
            .authorize(&proof, Effect::Settle(EVENT))
            .await
            .is_err()
    );
    assert!(retry.commit(delivery(&journal, 300)).await.is_err());
    assert_winner(&pool, &frame).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn withdrawn_registration_between_commit_and_receipt_stops_both_effects(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let frame = boot("publish_cbor_hex");
    let (proof, _) = live.commit(delivery(&frame, 100)).await.unwrap();
    sqlx::query!("DELETE FROM metadata.asset_external_identifiers WHERE tenant_id = 'tenant-a'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
    assert!(live.authorize(&proof, Effect::Settle(EVENT)).await.is_err());
    assert_winner(&pool, &frame).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn failed_outer_commit_releases_nothing_and_a_retry_can_win(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.fail_boot ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            RAISE EXCEPTION 'injected at commit';
        END
        $$;

        CREATE CONSTRAINT TRIGGER fail_boot
            AFTER INSERT ON ingestion.canrover_application_work DEFERRABLE INITIALLY DEFERRED
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.fail_boot ();
        " })
    .execute(&pool)
    .await
    .unwrap();
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut first = connection(&pool, &mut host, &mapping, &policy);
    first.subscribed(false).await.unwrap();
    let frame = boot("publish_cbor_hex");
    assert_eq!(
        first.commit(delivery(&frame, 50)).await.unwrap_err(),
        Unavailable
    );
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
    drop(first);
    sqlx::query("DROP TRIGGER fail_boot ON ingestion.canrover_application_work")
        .execute(&pool)
        .await
        .unwrap();
    let mut retry = connection(&pool, &mut host, &mapping, &policy);
    retry.subscribed(true).await.unwrap();
    let (_, receipt) = retry.commit(delivery(&frame, 100)).await.unwrap();
    assert_eq!(receipt.unwrap(), expected_ack());
    assert_winner(&pool, &frame).await;
}

async fn append_orphan(pool: &PgPool, mapping: &Mapping, frame: &[u8]) {
    let orphan = PendingAcceptedMessage::new(
        AcceptedMessageId::new(
            "canrover.v1.6c094f59ecd273908831b74c4184c5a139523c69fc3662906be78fd46f166c96",
        )
        .unwrap(),
        mapping.route.route.tenant_id.clone(),
        mapping.route.route.device_asset_id.clone(),
        mapping.route.release.package().clone(),
        UnixTimeMillis::new(100),
        AcceptedPayload::new(frame),
    );
    fleetiq_postgres::PostgresAcceptedMessageLog::new(pool.clone())
        .append(&orphan)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn a_raw_message_without_event_evidence_cannot_be_adopted(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let frame = boot("publish_cbor_hex");

    append_orphan(&pool, &mapping, &frame).await;
    assert_eq!(
        live.commit(delivery(&frame, 100)).await.unwrap_err(),
        Rejected
    );
    assert_eq!(counts(&pool).await, (1, 0, 0, 0));
}

async fn blocked(pool: &PgPool, holder: i32, kind: &str) -> i32 {
    loop {
        if let Some(pid) = sqlx::query_scalar!(
            r#"
            SELECT activity.pid AS "pid!"
            FROM pg_stat_activity AS activity
                JOIN pg_locks AS lock ON lock.pid = activity.pid
            WHERE activity.datname = current_database()
                AND lock.locktype = $1
                AND NOT lock.granted
                AND $2 = ANY (pg_blocking_pids (activity.pid))
            "#,
            kind,
            holder
        )
        .fetch_optional(pool)
        .await
        .unwrap()
        {
            return pid;
        }
        tokio::task::yield_now().await;
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn concurrent_journal_replay_waits_for_the_entire_first_commit(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    // Two callbacks model a competing first delivery at the database boundary.
    let mut a = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut b = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut first = connection(&pool, &mut a, &mapping, &policy);
    let mut second = connection(&pool, &mut b, &mapping, &policy);
    first.subscribed(false).await.unwrap();
    second.subscribed(true).await.unwrap();
    let frame = boot("publish_cbor_hex");
    let journal = journal_replay();
    let mut controller = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE ingestion.canrover_application_work IN SHARE MODE")
        .execute(&mut *controller)
        .await
        .unwrap();
    let holder = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
        .fetch_one(&mut *controller)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        let winner = first.commit(delivery(&frame, 100));
        let retry = second.commit(delivery(&journal, 200));
        tokio::pin!(winner, retry);
        let writer = tokio::select! {
            _result = &mut winner => panic!("premature first result"),
            pid = blocked(&pool, holder, "relation") => pid,
        };
        tokio::select! {
            _result = &mut winner => panic!("premature first result"),
            _result = &mut retry => panic!("premature duplicate result"),
            _pid = blocked(&pool, writer, "transactionid") => {}
        }
        assert_eq!(counts(&pool).await, (0, 0, 0, 0));
        controller.commit().await.unwrap();
        let (one, two) = tokio::join!(winner, retry);
        assert_eq!(one.unwrap().1.unwrap(), expected_ack());
        assert_eq!(two.unwrap().1.unwrap(), expected_ack());
    })
    .await
    .expect("duplicate must wait for uncommitted raw identity");
    assert_winner(&pool, &frame).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn divergent_content_cannot_replace_the_winner_or_claim_its_receipt(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let frame = boot("publish_cbor_hex");
    live.commit(delivery(&frame, 100)).await.unwrap();
    let mut changed = frame.clone();
    let firmware = frame.windows(5).position(|s| s == b"1.2.0").unwrap();
    changed[firmware + 4] = b'1';
    // Without the required alert, the original rejection still holds. An
    // INSERT silently suppressed by a trigger must never release a receipt.
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.suppress_alert ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            RETURN NULL;
        END
        $$;

        CREATE TRIGGER suppress_alert
            BEFORE INSERT ON ingestion.canrover_operator_alerts
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.suppress_alert ();
        " })
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        live.commit(delivery(&changed, 200)).await.unwrap_err(),
        Rejected
    );
    assert_winner(&pool, &frame).await;
    quarantine::assert_no_damage(&pool).await;
    sqlx::query("DROP TRIGGER suppress_alert ON ingestion.canrover_operator_alerts")
        .execute(&pool)
        .await
        .unwrap();
    let (proof, receipt) = live.commit(delivery(&changed, 200)).await.unwrap();
    assert_ne!(receipt.as_deref(), Some(expected_ack().as_slice()));
    assert_eq!(
        receipt.unwrap(),
        quarantine::quarantine_ack("f4c7862b6cdd8b4f1ae4393e9ca71054")
    );
    live.authorize(&proof, Effect::Receipt(ACK)).await.unwrap();
    live.authorize(&proof, Effect::Settle(EVENT)).await.unwrap();
    let (_, retry) = live.commit(delivery(&frame, 300)).await.unwrap();
    assert_eq!(retry.unwrap(), expected_ack());
    assert_winner(&pool, &frame).await;
    for command in [
        "UPDATE ingestion.canrover_events SET history = TRUE",
        "DELETE FROM ingestion.canrover_application_work",
        "DELETE FROM ingestion.canrover_events",
    ] {
        let error = sqlx::query(command).execute(&pool).await.unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("23514")
        );
    }
    let error = sqlx::query(indoc::indoc! { r"
        INSERT INTO ingestion.canrover_application_work (
            tenant_id,
            message_id,
            status)
        SELECT 'tenant-b',
            message_id,
            'pending'
        FROM ingestion.canrover_events
        " })
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(
        error.as_database_error().unwrap().constraint(),
        Some("fk_canrover_application_work_event")
    );
    assert_winner(&pool, &frame).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn cancellation_during_commit_recovers_only_on_fresh_confirmation(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    // The deferred trigger can run only after the backend receives COMMIT.
    // Disconnect the live owner before the result is knowable to that owner.
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION ingestion.park_boot ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            PERFORM pg_advisory_xact_lock(755);
            RETURN NEW;
        END
        $$;

        CREATE CONSTRAINT TRIGGER park_boot
            AFTER INSERT ON ingestion.canrover_application_work DEFERRABLE INITIALLY DEFERRED
            FOR EACH ROW
            EXECUTE FUNCTION ingestion.park_boot ();
        " })
    .execute(&pool)
    .await
    .unwrap();
    let mut controller = pool.begin().await.unwrap();
    sqlx::query!("SELECT pg_advisory_xact_lock(755)")
        .execute(&mut *controller)
        .await
        .unwrap();
    let holder = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
        .fetch_one(&mut *controller)
        .await
        .unwrap();
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let frame = boot("publish_cbor_hex");
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut first = connection(&pool, &mut host, &mapping, &policy);
        first.subscribed(false).await.unwrap();
        tokio::select! {
            _result = first.commit(delivery(&frame,100)) => panic!("premature commit result"),
            _pid = blocked(&pool, holder, "advisory") => {}
        }
        drop(first);
        assert_eq!(counts(&pool).await, (0, 0, 0, 0));
        controller.commit().await.unwrap();
        // Queue behind the committing backend. Its transaction must end
        // before any further check and before a retry can supply missing data.
        sqlx::query!("SELECT pg_advisory_xact_lock(755)")
            .execute(&pool)
            .await
            .unwrap();
        assert_winner(&pool, &frame).await;
        let mut retry = connection(&pool, &mut host, &mapping, &policy);
        retry.subscribed(true).await.unwrap();
        let (_, receipt) = retry
            .commit(delivery(&journal_replay(), 500))
            .await
            .unwrap();
        assert_eq!(receipt.unwrap(), expected_ack());
        assert_winner(&pool, &frame).await;
    })
    .await
    .expect("unresolved commit did not finish");
}

async fn assert_denied(
    owner: &mut CanroverSubscriber<'_>,
    grants: &BrokerPolicy,
    listener: &tokio::net::TcpListener,
) {
    tokio::select! {
        biased;
        _socket = listener.accept() => panic!("contacted broker before commissioning"),
        result = owner.serve(grants) => assert_eq!(result, Err(Rejected)),
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn denied_assignments_never_open_a_broker_session(pool: PgPool) {
    use std::{fs, os::unix::fs::DirBuilderExt};

    let (mapping, policy) = provision(&pool).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dir = std::env::temp_dir().join(format!("fms-session-{}", getrandom::u64().unwrap()));
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let tls = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let transport = Subscriber::open(Config {
        host: "127.0.0.1".into(),
        port: listener.local_addr().unwrap().port(),
        client_id: "normaliser".into(),
        org: "demo".into(),
        did: "CR1-000017".into(),
        max_payload: 1400,
        ca: tls.cert.pem().into_bytes(),
        certificate: tls.cert.pem().into_bytes(),
        private_key: tls.signing_key.serialize_pem().into_bytes(),
        session_dir: dir.clone(),
    })
    .unwrap();
    let mut owner = CanroverSubscriber {
        transport,
        host: Commissioning::new("lab".into(), vec!["CR1-000017".into()]).unwrap(),
        mapping: &mapping,
        subscriber: Identity {
            broker: "lab",
            peer: &mapping.normaliser,
            tenant: &mapping.route.route.tenant_id,
            channel: &mapping.route.route.channel_id,
        },
        max_payload: 1400,
        pool: pool.clone(),
        execution: IsolatedLive::new(pool.clone(), dir.join("must-not-run")),
        adapter: None,
    };
    let mut incomplete = policy.clone();
    incomplete.grants.clear();
    assert_denied(&mut owner, &policy, &listener).await;
    owner.host = Commissioning::new("lab".into(), vec![]).unwrap();
    assert_denied(&mut owner, &incomplete, &listener).await;
    owner.host = Commissioning::new("lab".into(), vec![]).unwrap();
    sqlx::query!("UPDATE metadata.tenants SET is_active = FALSE WHERE tenant_id = 'tenant-a'")
        .execute(&pool)
        .await
        .unwrap();
    assert_denied(&mut owner, &policy, &listener).await;
    owner.close().await.unwrap();
    fs::remove_dir(dir).unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn database_requires_a_scoped_identity_admitted_route_and_matching_work(pool: PgPool) {
    let (mapping, _) = provision(&pool).await;
    append_orphan(&pool, &mapping, &boot("publish_cbor_hex")).await;
    // Try direct inserts the live host would never issue. Each fault must
    // be rejected independently, including a missing handoff at outer commit.
    for (sequence, revision) in [(1130_i64, 1_i64), (1129, 2), (1129, 1)] {
        let mut tx = pool.begin().await.unwrap();
        let event = insert_boot(&mut tx, sequence, revision).await;
        if sequence != 1129 {
            assert_eq!(
                event.unwrap_err().as_database_error().unwrap().constraint(),
                Some("ck_canrover_events_id")
            );
        } else if revision != 1 {
            assert_eq!(
                event
                    .unwrap_err()
                    .as_database_error()
                    .unwrap()
                    .code()
                    .as_deref(),
                Some("23514")
            );
        } else {
            assert_eq!(event.unwrap().rows_affected(), 1);
            let error = tx.commit().await.unwrap_err();
            assert_eq!(
                error.as_database_error().unwrap().constraint(),
                Some("fk_canrover_events_work")
            );
        }
    }
    assert_eq!(counts(&pool).await, (1, 0, 0, 0));
}

async fn insert_boot(
    db: &mut PgConnection,
    sequence: i64,
    revision: i64,
) -> sqlx::Result<sqlx::postgres::PgQueryResult> {
    let stable = boot("digest_input_hex");
    let execution = replay_fingerprint();
    // The upgrade case deliberately runs this same fixture on schema
    // 0062. Populate just the fields present in that version of the row.
    sqlx::query!(
        r"
        WITH fixture AS (
            SELECT tenant_id,
                message_id,
                device_asset_id,
                'fms-lab' AS channel_id,
                $1::bigint AS route_revision,
                'lab' AS authority,
                'demo' AS org,
                'CR1-000017' AS did,
                'e' AS ring,
                412 AS boot,
                $2::bigint AS ring_sequence,
                'fms/v1/demo/dev/CR1-000017/evt' AS topic,
                1 AS qos,
                FALSE AS history,
                $3::bytea AS stable_bytes,
                1 AS execution_policy,
                $4::bytea AS execution_sha256,
                'accepted' AS outcome,
                FALSE AS device_alarm,
                TRUE AS requires_work,
                'none' AS clock_source,
                850 AS source_ms,
                1798105687800 AS published_at_ms
            FROM ingestion.accepted_messages
            WHERE tenant_id = 'tenant-a')
        INSERT INTO ingestion.canrover_events
        SELECT (jsonb_populate_record(NULL::ingestion.canrover_events, to_jsonb (f))).*
        FROM fixture f
        ",
        revision,
        sequence,
        &stable,
        execution.as_slice()
    )
    .execute(db)
    .await
}

async fn stage_snapshot(db: &mut PgConnection, topic: &str) {
    sqlx::query("INSERT INTO snapshots VALUES ( $1)")
        .bind(topic)
        .execute(db)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn retained_snapshots_require_a_committed_disposition_and_never_earn_receipts(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let input = Delivery {
        topic: "fms/v1/demo/dev/CR1-000017/meta",
        retained: true,
        ..delivery(b"opaque", 100)
    };
    assert_eq!(live.commit(input).await.unwrap_err(), Rejected);
    drop(live);

    sqlx::query("CREATE TABLE snapshots ( topic text)")
        .execute(&pool)
        .await
        .unwrap();
    let mut live = with_snapshots(
        &pool,
        &mut host,
        &mapping,
        &policy,
        async |db: &mut PgConnection, input: Delivery<'_>| {
            stage_snapshot(db, input.topic).await;
            if input.payload == b"fail" {
                return Err(Unavailable);
            }
            Ok(())
        },
    );
    live.subscribed(true).await.unwrap();
    for suffix in ["meta", "status"] {
        let topic = format!("fms/v1/demo/dev/CR1-000017/{suffix}");
        let input = Delivery {
            topic: &topic,
            retained: true,
            ..delivery(b"opaque", 100)
        };
        let (proof, receipt) = live.commit(input).await.unwrap();
        assert_eq!(receipt, None);
        assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
        live.authorize(&proof, Effect::Settle(&topic))
            .await
            .unwrap();
    }
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
    let failed = Delivery {
        topic: "fms/v1/demo/dev/CR1-000017/status",
        retained: true,
        ..delivery(b"fail", 200)
    };
    assert_eq!(live.commit(failed).await.unwrap_err(), Unavailable);
    let topics: Vec<String> = sqlx::query_scalar("SELECT topic FROM snapshots ORDER BY topic")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(
        topics,
        [
            "fms/v1/demo/dev/CR1-000017/meta",
            "fms/v1/demo/dev/CR1-000017/status"
        ]
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn suspension_fences_snapshot_commit_and_settlement(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    sqlx::query("CREATE TABLE snapshots ( topic text)")
        .execute(&pool)
        .await
        .unwrap();
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let stage = async |db: &mut PgConnection, input: Delivery<'_>| {
        stage_snapshot(db, input.topic).await;
        if input.topic.ends_with("/status") {
            // Commit an independent suspension after resolution but before
            // the staged transaction can acquire its authority locks.
            sqlx::query!(
                "UPDATE metadata.tenants SET is_active = FALSE WHERE tenant_id = 'tenant-a'"
            )
            .execute(&pool)
            .await
            .unwrap();
        }
        Ok(())
    };
    let mut live = with_snapshots(&pool, &mut host, &mapping, &policy, stage);
    live.subscribed(false).await.unwrap();
    let meta = "fms/v1/demo/dev/CR1-000017/meta";
    let (proof, _) = live
        .commit(Delivery {
            topic: meta,
            retained: true,
            ..delivery(b"opaque", 100)
        })
        .await
        .unwrap();
    // A second host can lose commit authority independently of the
    // first connection, which must recheck its own outstanding settlement.
    let mut second_host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut other = with_snapshots(&pool, &mut second_host, &mapping, &policy, stage);
    other.subscribed(false).await.unwrap();
    let status = Delivery {
        topic: "fms/v1/demo/dev/CR1-000017/status",
        retained: true,
        ..delivery(b"opaque", 200)
    };
    assert_eq!(other.commit(status).await.unwrap_err(), Rejected);
    assert!(live.authorize(&proof, Effect::Settle(meta)).await.is_err());
    let topics: Vec<String> = sqlx::query_scalar("SELECT topic FROM snapshots")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(topics, [meta]);
}

mod quarantine;

mod recovery;

mod state;

mod application;

mod alarms;

mod sequences;

mod timing;

mod diagnostics;
mod telemetry;
