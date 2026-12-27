//! Durable application behavior under the commissioned device authority.
use super::*;

const ALARM: &str = "fms/v1/demo/dev/CR1-000017/alm";
const RECOVER: &str = "fms/v1/demo/dev/CR1-000017/recover";

fn alarm(payload: &[u8]) -> Delivery<'_> {
    Delivery {
        topic: ALARM,
        ..delivery(payload, 100)
    }
}

fn wrap_activation(stable: &[u8]) -> Vec<u8> {
    let mut wrapped = recovery::wrap(stable, false);
    // E2 uses sequence 1131 in the recovery header as well.
    let seq = wrapped.windows(3).position(|k| k == b"bsq").unwrap();
    wrapped[seq + 5] = 0x6b;
    wrapped
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn pinned_activation_and_recovery_share_one_durable_handoff(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.subscribed(false).await.unwrap();
    let active = vector("E2-alarm", "publish_cbor_hex");
    let stable = vector("E2-alarm", "digest_input_hex");
    let wrapped = wrap_activation(&stable);
    assert_eq!(live.commit(alarm(&active)).await.unwrap_err(), Rejected);
    live.records = Records::Application;
    for (topic, bytes) in [(ALARM, active), (RECOVER, wrapped)] {
        let (proof, receipt) = live
            .commit(Delivery {
                topic,
                ..alarm(&bytes)
            })
            .await
            .unwrap();
        assert_eq!(
            receipt.unwrap(),
            hex(concat!(
                "a3626d746361636b6270768201006461636b738185616519019c19046b68616363657074656450",
                "8c045b44b066c4391e3a10d405a8b70f",
            ))
        );
        live.authorize(&proof, Effect::Receipt(ACK)).await.unwrap();
        live.authorize(&proof, Effect::Settle(topic)).await.unwrap();
        assert_eq!(counts(&pool).await, (1, 1, 1, 0));
    }
}

const CLEAR: &[u8] = b"\xadab\x19\x01\x9cakkcan.bus_offam\x19\x04\x00bbyfdevicebmtcalmbpv\x82\x01\x00bsq\x19\x04lbstgclearedbtq\xa1csrcdnonecaid\x19\x04kcbus\x00csev\x03csrccdev";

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

async fn restart(pool: &PgPool) -> CanroverConsumer {
    CanroverConsumer::open(
        (*pool.connect_options()).clone(),
        TenantId::new("tenant-a").unwrap(),
    )
    .await
    .unwrap()
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn restart_preserves_each_transition_once_even_when_clear_arrives_first(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.records = Records::Application;
    live.subscribed(false).await.unwrap();
    let active = vector("E2-alarm", "publish_cbor_hex");
    let (_, receipt) = live.commit(alarm(CLEAR)).await.unwrap();
    assert_eq!(
        receipt.unwrap(),
        hex(concat!(
            "a3626d746361636b6270768201006461636b738185616519019c19046c68616363657074656450",
            "9a375996d233163991f220735dc0271a",
        ))
    );
    for bytes in [&active[..], CLEAR, &active] {
        assert!(live.commit(alarm(bytes)).await.unwrap().1.is_some());
    }
    assert_eq!(counts(&pool).await, (2, 2, 2, 0));
    let app = restart(&pool).await;
    assert!(app.consume_one().await.unwrap());
    assert!(app.consume_one().await.unwrap());
    assert_eq!(current(&pool).await, []);
    for bytes in [CLEAR, &active] {
        assert!(live.commit(alarm(bytes)).await.unwrap().1.is_some());
    }
    assert!(!restart(&pool).await.consume_one().await.unwrap());
    assert_eq!(timeline(&pool).await, TRANSITIONS);
}

const TRANSITIONS: [(i64, bool, i64); 2] = [(1131, true, 1_798_106_430_100), (1132, false, 1024)];

async fn timeline(pool: &PgPool) -> Vec<(i64, bool, i64)> {
    sqlx::query!(
        r#"
        SELECT ring_sequence AS "sq!",
            active AS "active!",
            source_ms AS "ms!"
        FROM ingestion.canrover_device_alarm_history
        WHERE tenant_id = 'tenant-a'
            AND device_asset_id = 'device-a'
            AND boot = 412
            AND alarm_id = 1131
            AND alarm_key = 'can.bus_off'
            AND bus = 0
            AND severity = 3
        ORDER BY ring_sequence
    "#
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|r| (r.sq, r.active, r.ms))
    .collect()
}

const STATUS: &str = "fms/v1/demo/dev/CR1-000017/status";

fn status(payload: &[u8]) -> Delivery<'_> {
    Delivery {
        topic: STATUS,
        retained: true,
        ..delivery(payload, 200)
    }
}

// One connection in boot 412. E1131 is the activation, E1132 the clear.
fn heartbeat(up: u8, next: u16, listed: bool) -> Vec<u8> {
    let mut bytes = b"\xabab".to_vec();
    bytes.extend(b"\x19\x01\x9caq\xa3ae\x82\x00\x19");
    bytes.extend(next.to_be_bytes());
    bytes.extend(
        b"at\x82\x00\x02cpct\x00bcn\x01bevbhbbhb\x18\x3cbmtfstatusbpv\x82\x01\x00bstfonlinebup",
    );
    bytes.push(up);
    bytes.extend(b"calm");
    if listed {
        bytes.extend(b"\x81\x84kcan.bus_offcdev\x19\x04k\x00");
    } else {
        bytes.push(0x80);
    }
    bytes.extend(b"cdidjCR1-000017");
    bytes
}

async fn current(pool: &PgPool) -> Vec<(String, i64, i64)> {
    sqlx::query!(
        r#"
        SELECT did AS "did!",
            boot AS "boot!",
            alarm_id AS "id!"
        FROM ingestion.canrover_current_device_alarms
        WHERE tenant_id = 'tenant-a'
        ORDER BY did,
            boot,
            alarm_id
    "#
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|r| (r.did, r.boot, r.id))
    .collect()
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn newer_status_closes_during_outage_and_fences_old_deliveries_in_both_orders(pool: PgPool) {
    outage(pool, false).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn newer_status_still_wins_when_the_clear_completes_first(pool: PgPool) {
    outage(pool, true).await;
}

async fn outage(pool: PgPool, clear_first: bool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let active = vector("E2-alarm", "publish_cbor_hex");
    let listed = heartbeat(3, 1132, true);
    for bytes in [&active[..], CLEAR] {
        assert!(live.commit(alarm(bytes)).await.unwrap().1.is_some());
    }
    assert_eq!(live.commit(status(&listed)).await.unwrap().1, None);
    assert_eq!(current(&pool).await, [("CR1-000017".into(), 412, 1131)]);
    assert_eq!(
        live.commit(status(&heartbeat(3, 1133, false)))
            .await
            .unwrap()
            .1,
        None
    );
    assert_eq!(current(&pool).await, []);
    for order in [[&active[..], CLEAR], [CLEAR, &active]] {
        for bytes in order {
            assert!(live.commit(alarm(bytes)).await.unwrap().1.is_some());
        }
        live.commit(status(&listed)).await.unwrap();
        assert_eq!(current(&pool).await, []);
        assert_eq!(timeline(&pool).await, []);
    }

    // Hold the other lease to force each completion order independently,
    // including on hosts with coarse database clocks.
    let first = usize::from(clear_first);
    let mut held = pool.begin().await.unwrap();
    sqlx::query!(
        r"
        SELECT p.message_id
        FROM ingestion.canrover_application_progress p
            JOIN ingestion.canrover_application_inputs i USING (tenant_id, message_id)
        WHERE tenant_id = 'tenant-a'
            AND i.ring_sequence = $1
        FOR UPDATE
            OF p
        ",
        TRANSITIONS[1 - first].0
    )
    .fetch_one(&mut *held)
    .await
    .unwrap();
    let app = restart(&pool).await;
    assert!(app.consume_one().await.unwrap());
    assert_eq!(timeline(&pool).await, [TRANSITIONS[first]]);
    assert_eq!(current(&pool).await, []);
    held.rollback().await.unwrap();
    assert!(app.consume_one().await.unwrap());
    assert_eq!(timeline(&pool).await, TRANSITIONS);
    assert_eq!(current(&pool).await, []);
    assert!(!app.consume_one().await.unwrap());
    assert_eq!(counts(&pool).await, (2, 2, 2, 0));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn stale_reports_will_and_expiry_cannot_clear_a_listed_alarm(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let reader = state::reader(&live);
    let listed = heartbeat(3, 1132, true);
    for bytes in [
        listed.clone(),
        heartbeat(2, 1133, false),
        heartbeat(4, 1131, false),
    ] {
        assert_eq!(live.commit(status(&bytes)).await.unwrap().1, None);
        assert_eq!(current(&pool).await, [("CR1-000017".into(), 412, 1131)]);
    }
    let will =
        b"\xa7ab\x19\x01\x9cbcn\x01bevclwtbmtfstatusbpv\x82\x01\x00bstgofflinecdidjCR1-000017";
    live.commit(status(will)).await.unwrap();
    let at = async |time| {
        reader
            .read(&policy, UnixTimeMillis::new(time))
            .await
            .unwrap()
            .device
    };
    assert_eq!(
        at(10_200).await,
        DeviceEvidence::Reported(fleetiq_canrover::Mode::Offline)
    );
    assert_eq!(at(120_200).await, DeviceEvidence::Stale);
    assert_eq!(current(&pool).await, [("CR1-000017".into(), 412, 1131)]);
    // Exactly q.e[1] can clear the listed activation, even from backlog.
    let mut clear = CLEAR.to_vec();
    clear[0] += 1;
    clear.splice(6..6, *b"ah\xf5");
    assert!(live.commit(alarm(&clear)).await.unwrap().1.is_some());
    assert!(restart(&pool).await.consume_one().await.unwrap());
    assert_eq!(current(&pool).await, []);
    assert!(
        live.commit(alarm(&vector("E2-alarm", "publish_cbor_hex")))
            .await
            .unwrap()
            .1
            .is_some()
    );
    assert!(restart(&pool).await.consume_one().await.unwrap());
    assert_eq!(current(&pool).await, []);
}

async fn other_device(
    pool: &PgPool,
    mut mapping: Mapping,
    mut policy: BrokerPolicy,
) -> (Mapping, BrokerPolicy) {
    use fleetiq_ingestion::{ProtocolRouteCommand, ProtocolRouteWrite};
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
            'Second device');

        INSERT INTO metadata.communication_devices (
            tenant_id,
            device_asset_id)
        VALUES (
            'tenant-a',
            'device-b');

        INSERT INTO metadata.asset_external_identifiers (
            tenant_id,
            asset_id,
            identifier_kind,
            authority,
            identifier_value)
        VALUES (
            'tenant-a',
            'device-b',
            'canrover',
            'lab',
            'CR1-000018');
    " })
    .execute(pool)
    .await
    .unwrap();
    let route = mapping.route.route;
    let ProtocolRouteWrite::Committed(route) = PostgresProtocolRoutingRepository::new(pool.clone())
        .change(&ProtocolRouteCommand {
            tenant_id: route.tenant_id,
            device_asset_id: fleetiq_domain::AssetId::new("device-b").unwrap(),
            channel_id: route.channel_id,
            expected_revision: 0,
            selection: route.selection,
            actor_id: route.actor_id,
            recorded_at: route.recorded_at,
        })
        .await
        .unwrap()
    else {
        panic!("second route was not committed")
    };
    mapping.route.route = route;
    mapping.device.client_id = "CR1-000018".into();
    mapping.device.principal = "sender-b".into();
    for grant in &mut policy.grants {
        grant.topic = grant.topic.replace("CR1-000017", "CR1-000018");
        if grant.peer.client_id == "CR1-000017" {
            grant.peer = mapping.device.clone();
        }
    }
    (mapping, policy)
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn reused_activation_numbers_are_independent_across_devices_and_boots(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let (other, rights) = other_device(&pool, mapping.clone(), policy.clone()).await;
    let active = vector("E2-alarm", "publish_cbor_hex");
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut second = connection(&pool, &mut host, &other, &rights);
    second.records = Records::Application;
    second.subscribed(false).await.unwrap();
    let other_topic = "fms/v1/demo/dev/CR1-000018/alm";
    assert!(
        second
            .commit(Delivery {
                topic: other_topic,
                ..alarm(&active)
            })
            .await
            .unwrap()
            .1
            .is_some()
    );
    drop(second);

    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut first = connection(&pool, &mut host, &mapping, &policy);
    first.records = Records::Application;
    first.stage_snapshot = None;
    first.subscribed(false).await.unwrap();
    let mut reboot = active.clone();
    reboot[5] += 1;
    let app = restart(&pool).await;
    assert!(app.consume_one().await.unwrap());
    for bytes in [&active[..], &reboot, CLEAR] {
        assert!(first.commit(alarm(bytes)).await.unwrap().1.is_some());
        assert!(app.consume_one().await.unwrap());
    }
    let expected = [
        ("CR1-000017".into(), 413, 1131),
        ("CR1-000018".into(), 412, 1131),
    ];
    assert_eq!(current(&pool).await, expected);
    // Previous boot's larger sequence cannot close the next boot.
    first
        .commit(status(&heartbeat(5, 1200, false)))
        .await
        .unwrap();
    assert_eq!(current(&pool).await, expected);
    let mut reset = heartbeat(1, 1132, false);
    reset[5] += 1;
    first.commit(status(&reset)).await.unwrap();
    assert_eq!(current(&pool).await, [("CR1-000018".into(), 412, 1131)]);
    assert!(!app.consume_one().await.unwrap());
    assert_eq!(counts(&pool).await, (4, 4, 4, 0));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn equipment_authority_and_guest_rejection_cannot_claim_a_device_alarm(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &quarantine::GuestRejection(1),
    );
    live.records = Records::Application;
    live.subscribed(false).await.unwrap();
    let active = vector("E2-alarm", "publish_cbor_hex");
    assert_eq!(live.commit(alarm(&active)).await.unwrap_err(), Rejected);
    drop(live);
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.records = Records::Application;
    live.subscribed(true).await.unwrap();
    let mut equip = vector("E2-alarm", "digest_input_hex");
    let at = equip.windows(7).position(|k| k == b"fdevice").unwrap();
    equip.splice(at..at + 7, *b"eequip");
    let mut reserved = vector("E2-alarm", "digest_input_hex");
    let at = reserved
        .windows(11)
        .position(|k| k == b"can.bus_off")
        .unwrap();
    reserved[at..at + 11].copy_from_slice(b"data.future");
    let mut partial = reserved.clone();
    let version = partial.windows(3).position(|k| k == b"bpv").unwrap();
    partial.drain(version..version + 6);
    partial[0] -= 1;
    let kind = equip.windows(3).position(|k| k == b"bmt").unwrap();
    let mut no_kind = equip.clone();
    no_kind.drain(kind..kind + 7);
    no_kind[0] -= 1;
    let mut wrong_slot = no_kind.clone();
    let by = wrong_slot.windows(3).position(|k| k == b"bby").unwrap();
    wrong_slot.drain(by..by + 9);
    wrong_slot[0] -= 1;
    let src = wrong_slot.windows(4).position(|k| k == b"cdev").unwrap();
    wrong_slot.splice(src..src + 4, *b"ba1");
    for (topic, bytes) in [
        (RECOVER, wrap_activation(&wrong_slot)),
        (RECOVER, wrap_activation(&equip[..kind])),
        (RECOVER, wrap_activation(&no_kind)),
        (RECOVER, wrap_activation(&partial)),
        (RECOVER, wrap_activation(&reserved[..reserved.len() - 1])),
        (ALARM, reserved.clone()),
        (RECOVER, wrap_activation(&reserved)),
        (ALARM, equip.clone()),
        (RECOVER, wrap_activation(&equip)),
        (EVENT, active.clone()),
    ] {
        let (proof, receipt) = live
            .commit(Delivery {
                topic,
                ..alarm(&bytes)
            })
            .await
            .unwrap();
        assert_eq!(receipt, None);
        assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
    }
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
    // A verified recovery wins before the direct retry.
    let wrapped = wrap_activation(&vector("E2-alarm", "digest_input_hex"));
    let (_, receipt) = live
        .commit(Delivery {
            topic: RECOVER,
            ..alarm(&wrapped)
        })
        .await
        .unwrap();
    assert!(
        receipt
            .as_ref()
            .unwrap()
            .windows(8)
            .any(|s| s == b"accepted")
    );
    assert_eq!(live.commit(alarm(&active)).await.unwrap().1, receipt);
    let mut conflict = active;
    let at = conflict.windows(4).position(|k| k == b"cbus").unwrap();
    conflict[at + 4] = 1;
    let (_, receipt) = live.commit(alarm(&conflict)).await.unwrap();
    assert!(receipt.unwrap().windows(11).any(|s| s == b"quarantined"));
    assert_eq!(counts(&pool).await, (1, 1, 1, 0));
    assert!(restart(&pool).await.consume_one().await.unwrap());
    assert_eq!(current(&pool).await, [("CR1-000017".into(), 412, 1131)]);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn an_older_publication_and_a_different_bus_cannot_clear_a_condition(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    for (next, listed, time) in [
        (1132, true, 1_798_106_430_300_u64),
        (1133, false, 1_798_106_430_200),
    ] {
        let mut bytes = heartbeat(3, next, listed);
        let at = bytes.windows(3).position(|k| k == b"bup").unwrap();
        bytes[0] += 1;
        bytes.splice(at..at, b"btp\x1b".iter().copied().chain(time.to_be_bytes()));
        live.commit(status(&bytes)).await.unwrap();
        assert_eq!(current(&pool).await, [("CR1-000017".into(), 412, 1131)]);
    }
    let mut clear = CLEAR.to_vec();
    let at = clear.windows(4).position(|k| k == b"cbus").unwrap();
    clear[at + 4] = 1;
    assert!(live.commit(alarm(&clear)).await.unwrap().1.is_some());
    assert!(restart(&pool).await.consume_one().await.unwrap());
    assert_eq!(current(&pool).await, [("CR1-000017".into(), 412, 1131)]);
}

mod durability;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn a_new_minor_alarm_can_replace_a_known_one_without_inventing_a_bus(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    live.commit(status(&heartbeat(2, 1132, true)))
        .await
        .unwrap();
    let mut changed = heartbeat(3, 1134, true);
    let at = changed.windows(4).position(|k| k == b"bpv\x82").unwrap();
    changed[at + 5] = 1;
    let at = changed.windows(5).position(|k| k == b"calm\x81").unwrap();
    changed.splice(at + 5..at + 5 + 21, *b"\x84lfuture.alarmcdev\x19\x04m\xf6");
    live.commit(status(&changed)).await.unwrap();
    assert_eq!(current(&pool).await, [("CR1-000017".into(), 412, 1133)]);
    let future = b"\xacab\x19\x01\x9caklfuture.alarmam\x19\x04\x00bbyfdevicebmtcalmbpv\x82\x01\x01bsq\x19\x04mbstfactivebtq\xa1csrcdnonecaid\x19\x04mcsev\x01csrccdev";
    let (_, receipt) = live.commit(alarm(future)).await.unwrap();
    assert!(receipt.unwrap().windows(8).any(|s| s == b"accepted"));
    assert!(restart(&pool).await.consume_one().await.unwrap());
    assert_eq!(current(&pool).await, [("CR1-000017".into(), 412, 1133)]);
}
