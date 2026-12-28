//! Exercise the real commissioning, staging, view and settlement boundaries.
use super::*;
use fleetiq_canrover::Mode;

const META: &str = "fms/v1/demo/dev/CR1-000017/meta";
const STATUS: &str = "fms/v1/demo/dev/CR1-000017/status";

pub(super) fn example(name: &str) -> Vec<u8> {
    let examples: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../../contracts/mqtt/canrover/v1/state-examples.json"
    ))
    .unwrap();
    hex(examples[name]["cbor_hex"].as_str().unwrap())
}

fn retained<'a>(topic: &'a str, payload: &'a [u8], at: u64) -> Delivery<'a> {
    Delivery {
        topic,
        retained: true,
        ..delivery(payload, at)
    }
}

pub(super) fn reader<E, S>(live: &Connection<'_, E, S>) -> CanroverStateReader {
    CanroverStateReader::new(
        live.pool.clone(),
        live.host
            .state_scope(live.session.as_ref().unwrap())
            .unwrap(),
    )
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn committed_state_preserves_slots_and_expires_without_a_receipt(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.stage_snapshot = None;
    live.subscribed(false).await.unwrap();
    let reader = reader(&live);
    for (topic, name, at) in [
        (META, "meta", 10),
        (STATUS, "birth", 20),
        (STATUS, "hb", 30),
    ] {
        let (proof, receipt) = live
            .commit(retained(topic, &example(name), at))
            .await
            .unwrap();
        assert_eq!(receipt, None);
        assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
        live.authorize(&proof, Effect::Settle(topic)).await.unwrap();
        if name == "birth" {
            let view = reader.read(&policy, UnixTimeMillis::new(20)).await.unwrap();
            assert_eq!(view.device, DeviceEvidence::Snapshot);
            assert_eq!(view.battery_status(), None);
            assert_eq!(view.metadata.unwrap().lists[1].crc, 0x0102_0304);
        }
    }
    drop(live);
    let at = async |now| {
        reader
            .read(&policy, UnixTimeMillis::new(now))
            .await
            .unwrap()
    };
    assert_eq!(at(29).await.device, DeviceEvidence::Unknown);
    assert_eq!(
        at(120_029).await.device,
        DeviceEvidence::Reported(Mode::Online)
    );
    assert_eq!(at(120_030).await.device, DeviceEvidence::Stale);
    assert!(at(120_029).await.battery_status().is_some());
    assert_eq!(at(120_030).await.battery_status(), None);
    assert_eq!(at(120_030).await.telemetry_age, None);
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
}

fn counters(name: &str, boot: u8, connection: u8) -> Vec<u8> {
    let mut bytes = example(name);
    bytes[3] = boot;
    if name != "meta" {
        let start = bytes.windows(3).position(|k| k == b"bcn").unwrap();
        bytes[start + 3] = connection;
    }
    bytes
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn duplicate_and_delayed_wills_cannot_override_new_births_or_refresh_the_clock(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.stage_snapshot = None;
    live.subscribed(false).await.unwrap();
    let reader = reader(&live);
    let at = async |now| {
        reader
            .read(&policy, UnixTimeMillis::new(now))
            .await
            .unwrap()
    };
    for (name, cn, t) in [
        ("birth", 1, 10),
        ("change", 1, 20),
        ("birth", 1, 21),
        ("change", 1, 22),
    ] {
        live.commit(retained(STATUS, &counters(name, 1, cn), t))
            .await
            .unwrap();
    }
    assert_eq!(at(22).await.received, Some(UnixTimeMillis::new(20)));
    assert_eq!(
        at(22).await.device,
        DeviceEvidence::Reported(Mode::Degraded)
    );
    let alerts = async || {
        sqlx::query_scalar!(
            r#"
            SELECT queue_alert AS "alert!"
            FROM ingestion.canrover_snapshots
            WHERE queue_alert IS NOT NULL
            ORDER BY evidence_id
            "#
        )
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    assert_eq!(alerts().await, ["raised"]);
    for (name, t) in [("will", 30), ("will", 40), ("hb", 50)] {
        live.commit(retained(STATUS, &example(name), t))
            .await
            .unwrap();
    }
    assert_eq!(at(10_029).await.device, DeviceEvidence::Unknown);
    assert_eq!(alerts().await, ["raised"]);
    live.commit(retained(STATUS, &counters("birth", 1, 2), 10_029))
        .await
        .unwrap();
    live.commit(retained(STATUS, &example("will"), 10_030))
        .await
        .unwrap();
    assert_eq!(
        at(10_030).await.device,
        DeviceEvidence::Reported(Mode::Online)
    );
    assert_eq!(alerts().await, ["raised", "cleared"]);
    live.commit(retained(STATUS, &counters("will", 1, 2), 11_000))
        .await
        .unwrap();
    live.commit(retained(STATUS, &counters("will", 1, 2), 12_000))
        .await
        .unwrap();
    assert_eq!(at(20_999).await.device, DeviceEvidence::Unknown);
    let expired = at(21_000).await;
    assert_eq!(expired.device, DeviceEvidence::Reported(Mode::Offline));
    assert_eq!(expired.received, Some(UnixTimeMillis::new(11_000)));
    live.commit(retained(STATUS, &counters("birth", 2, 1), 22_000))
        .await
        .unwrap();
    live.commit(retained(STATUS, &counters("will", 1, 3), 23_000))
        .await
        .unwrap();
    assert_eq!(
        at(23_000).await.device,
        DeviceEvidence::Reported(Mode::Online)
    );
    live.commit(retained(STATUS, &counters("shutdown", 2, 1), 24_000))
        .await
        .unwrap();
    assert_eq!(
        at(24_000).await.device,
        DeviceEvidence::Reported(Mode::Offline)
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn reconnect_and_reboot_fence_metadata_and_older_reports(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.stage_snapshot = None;
    live.subscribed(false).await.unwrap();
    let reader = reader(&live);
    let at = async |now| {
        reader
            .read(&policy, UnixTimeMillis::new(now))
            .await
            .unwrap()
    };
    live.commit(retained(META, &example("meta"), 10))
        .await
        .unwrap();
    live.commit(retained(STATUS, &example("birth"), 20))
        .await
        .unwrap();
    live.commit(retained(STATUS, &example("change"), 30))
        .await
        .unwrap();
    drop(live);
    let mut resumed = connection(&pool, &mut host, &mapping, &policy);
    resumed.stage_snapshot = None;
    resumed.subscribed(true).await.unwrap();
    resumed
        .commit(retained(META, &example("meta"), 200_000))
        .await
        .unwrap();
    resumed
        .commit(retained(STATUS, &example("change"), 200_010))
        .await
        .unwrap();
    let old = at(200_010).await;
    assert_eq!(old.device, DeviceEvidence::Stale);
    assert_eq!(old.metadata.unwrap().received, UnixTimeMillis::new(10));
    assert_eq!(old.queue_stuck_since, Some(UnixTimeMillis::new(30)));
    resumed
        .commit(retained(META, &counters("meta", 2, 1), 200_020))
        .await
        .unwrap();
    resumed
        .commit(retained(STATUS, &counters("hb", 1, 3), 200_021))
        .await
        .unwrap();
    let waiting = at(200_021).await;
    assert_eq!(waiting.device, DeviceEvidence::Unknown);
    assert_eq!(waiting.queue_stuck_since, Some(UnixTimeMillis::new(30)));
    resumed
        .commit(retained(STATUS, &counters("birth", 2, 1), 200_030))
        .await
        .unwrap();
    resumed
        .commit(retained(META, &example("meta"), 200_040))
        .await
        .unwrap();
    let reboot = at(200_040).await;
    assert_eq!(reboot.metadata.unwrap().boot.get(), 2);
    assert_eq!(reboot.status.unwrap().boot().get(), 2);
    assert_eq!(reboot.queue_stuck_since, None);
    resumed
        .commit(retained(STATUS, &counters("birth", 3, 1), 200_050))
        .await
        .unwrap();
    assert!(at(200_050).await.metadata.is_none());
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn adapter_evidence_and_current_rights_are_independent_of_device_reports(pool: PgPool) {
    use fleetiq_ingestion::MqttConnectionState::{Disconnected, Subscribed};
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.stage_snapshot = None;
    live.subscribed(false).await.unwrap();
    let reader = reader(&live);
    let permit = live
        .host
        .adapter_permit(live.session.as_ref().unwrap())
        .unwrap();
    live.adapter = Some(
        PostgresIngestionDiagnostics::new(pool.clone())
            .begin_canrover_connection(permit)
            .await
            .unwrap(),
    );
    live.refresh().await;
    let view = reader.read(&policy, UnixTimeMillis::new(0)).await.unwrap();
    assert_eq!(view.device, DeviceEvidence::Unknown);
    assert_eq!(view.adapter.unwrap().state(), Subscribed);
    live.commit(retained(STATUS, &example("birth"), 50))
        .await
        .unwrap();
    live.commit(retained(STATUS, &example("hb"), 60))
        .await
        .unwrap();
    live.adapter.as_ref().unwrap().disconnected().await.unwrap();
    live.refresh().await;
    let view = reader.read(&policy, UnixTimeMillis::new(61)).await.unwrap();
    assert_eq!(view.adapter.unwrap().state(), Disconnected);
    assert_eq!(view.device, DeviceEvidence::Reported(Mode::Online));
    let mut denied = policy.clone();
    denied.grants.pop().unwrap();
    assert_eq!(
        reader
            .read(&denied, UnixTimeMillis::new(62))
            .await
            .unwrap_err(),
        Rejected
    );
    drop(live);
    let tenant = TenantId::new("tenant-b").unwrap();
    let mut other = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut foreign = connection(&pool, &mut other, &mapping, &policy);
    foreign.subscriber.tenant = &tenant;
    assert_eq!(foreign.subscribed(true).await.unwrap_err(), Rejected);
    assert_eq!(
        foreign
            .commit(retained(STATUS, &example("hb"), 64))
            .await
            .unwrap_err(),
        Rejected
    );
    sqlx::query!("UPDATE metadata.tenants SET is_active = FALSE WHERE tenant_id = 'tenant-a'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        reader
            .read(&policy, UnixTimeMillis::new(65))
            .await
            .unwrap_err(),
        Rejected
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn state_damage_requires_a_worker_and_an_atomic_alert_before_settlement(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let worker = quarantine::FailedTurn(Unavailable);
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &worker,
    );
    live.stage_snapshot = None;
    live.subscribed(false).await.unwrap();
    let mut invalid = example("birth");
    let pv = invalid.windows(3).position(|s| s == b"bpv").unwrap();
    invalid[pv + 4] = 2;
    assert_eq!(
        live.commit(retained(STATUS, &invalid, 10))
            .await
            .unwrap_err(),
        Unavailable
    );
    for input in [
        retained("fms/v1/demo/dev/OTHER/status", &invalid, 11),
        Delivery {
            qos: 0,
            ..retained(STATUS, &invalid, 12)
        },
        Delivery {
            retained: false,
            ..retained(STATUS, &invalid, 13)
        },
    ] {
        assert_eq!(live.commit(input).await.unwrap_err(), Rejected);
    }
    drop(live);
    quarantine::assert_no_damage(&pool).await;
    let worker = quarantine::GuestRejection(1);
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &worker,
    );
    live.stage_snapshot = None;
    live.subscribed(true).await.unwrap();
    assert_eq!(
        live.commit(retained(STATUS, &example("birth"), 15))
            .await
            .unwrap_err(),
        Rejected
    );
    let (proof, receipt) = live.commit(retained(STATUS, &invalid, 16)).await.unwrap();
    assert!(receipt.is_none());
    assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
    live.authorize(&proof, Effect::Settle(STATUS))
        .await
        .unwrap();
    let damage = sqlx::query_scalar!(
        r"
        SELECT payload
        FROM ingestion.canrover_quarantine
            JOIN ingestion.canrover_operator_alerts USING (tenant_id, delivery_id)
        WHERE reason = 'version'
            AND status = 'pending'
            AND ring IS NULL
            AND message_id IS NULL
        "
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(damage, [invalid]);
    assert!(
        reader(&live)
            .read(&policy, UnixTimeMillis::new(17))
            .await
            .unwrap()
            .status
            .is_none()
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn same_boot_metadata_replaces_slots_and_counts_only_applicable_progress(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.stage_snapshot = None;
    live.subscribed(false).await.unwrap();
    let reader = reader(&live);
    live.commit(retained(META, &example("meta"), 10))
        .await
        .unwrap();
    live.commit(retained(STATUS, &example("birth"), 20))
        .await
        .unwrap();
    live.commit(retained(STATUS, &example("hb"), 30))
        .await
        .unwrap();
    let changed = without_slots();
    live.commit(retained(META, &changed, 100_000))
        .await
        .unwrap();
    live.commit(retained(META, &changed, 200_000))
        .await
        .unwrap();
    let now = reader
        .read(&policy, UnixTimeMillis::new(219_999))
        .await
        .unwrap();
    assert_eq!(now.device, DeviceEvidence::Reported(Mode::Online));
    assert_eq!(
        now.metadata.unwrap().lists,
        Vec::<fleetiq_canrover::IdList>::new()
    );
    assert_eq!(now.received, Some(UnixTimeMillis::new(30)));
    assert_eq!(
        reader
            .read(&policy, UnixTimeMillis::new(220_000))
            .await
            .unwrap()
            .device,
        DeviceEvidence::Stale
    );
}

pub(super) fn without_slots() -> Vec<u8> {
    let mut changed = example("meta");
    let sources = changed.windows(5).position(|s| s == b"csrc\x82").unwrap();
    let caps = changed.windows(5).position(|s| s == b"dcaps").unwrap();
    changed.splice(sources + 4..caps, [0x80]);
    changed
}

mod durability;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn canrover_diagnostics_keep_stuck_evidence_when_both_observers_expire(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let app = diagnostics::operator(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = application_connection(&pool, &mut host, &mapping, &policy).await;
    let permit = live
        .host
        .adapter_permit(live.session.as_ref().unwrap())
        .unwrap();
    live.adapter = Some(
        PostgresIngestionDiagnostics::new(pool.clone())
            .begin_canrover_connection(permit)
            .await
            .unwrap(),
    );
    live.refresh().await;
    for (name, at) in [("birth", 10), ("change", 20), ("will", 30)] {
        live.commit(retained(STATUS, &example(name), at))
            .await
            .unwrap();
    }
    let body = diagnostics::read(&app, "tenant-a").await;
    assert_eq!(body["adapter"]["fresh"], true);
    assert_eq!(body["status"]["queue_stuck_since_ms"], 20);
    assert_eq!(body["status"]["received_at_ms"], 30);
    assert_eq!(body["status"]["within_heartbeat_window"], false);
    assert_eq!(body["telemetry_freshness"], "not_observed");
    sqlx::query!(
        r"
        UPDATE
            ingestion.mqtt_subscriber_evidence
        SET observed_at = statement_timestamp() - INTERVAL '2 minutes'
        WHERE tenant_id = 'tenant-a'
            AND device_asset_id = 'device-a'
        "
    )
    .execute(&pool)
    .await
    .unwrap();
    let expired = diagnostics::read(&app, "tenant-a").await;
    assert_eq!(expired["adapter"]["fresh"], false);
    assert_eq!(expired["adapter"]["state"], "subscribed");
    assert_eq!(expired["status"], body["status"]);
    live.commit(retained(STATUS, &counters("birth", 1, 2), 10_029))
        .await
        .unwrap();
    let cleared = diagnostics::read(&app, "tenant-a").await;
    assert_eq!(
        cleared["status"]["queue_stuck_since_ms"],
        serde_json::Value::Null
    );
}
