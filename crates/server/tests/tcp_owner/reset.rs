use super::{
    fixture::{claim, pin, reset},
    *,
};
use fleetiq_domain::{AssetId, TenantId, UnixTimeMillis};
use fleetiq_ingestion::{
    tcp_custody::{Proposal, RecordCopy, RecordCustody},
    tcp_reset::{Decision, Declaration},
};
use fleetiq_postgres::PostgresTcpOwner;
use fleetiq_protocol_host::record::ControlReply;

fn request(name: &str) -> Declaration {
    Declaration::parse(&reset(name)[14..24]).unwrap()
}

async fn check(owner: &PostgresTcpOwner, name: &str, ack: &str) {
    let req = request(name);
    let status = owner.reset(req).await.unwrap();
    let fence = owner.reset_guard(req, status).await.unwrap();
    assert_eq!(
        ControlReply::Reset(req.acknowledgement(status)).encode(),
        reset(ack)
    );
    fence.commit().await.unwrap();
}

async fn store(owner: &PostgresTcpOwner, name: &str, period: u32) -> Option<i64> {
    let tenant = TenantId::new("tenant-a").unwrap();
    let device = AssetId::new("device-a").unwrap();
    let bytes = reset(name);
    let copy = RecordCopy::new(&tenant, &device, &bytes[14..bytes.len() - 5]).unwrap();
    let proposal = Proposal {
        period: Some(period),
        received_at: UnixTimeMillis::new(1),
        pin: pin(),
    };
    let work = owner.custody().accept(copy, &proposal).await.ok()?;
    assert_eq!(work.period, period);
    Some(work.work_id)
}

async fn decisions(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM ingestion.tcp_queue_resets")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn first_contact_and_intact_upgrades(pool: PgPool) {
    seed(&pool).await;
    let suite: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/continuity.json"
    )).unwrap();
    let mut total = 0;
    for case in suite["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .filter(|c| c["kind"] == "upgrade")
    {
        total += 1;
        let before = decisions(&pool).await;
        let owner = claim(&pool).await;
        match case["input"]["condition"].as_str().unwrap() {
            "genuinely_new" => {
                check(&owner, "first", "first_ack").await;
                store(&owner, "first_data", 10).await.unwrap();
            }
            "previously_used_blank_indeterminate_cause" => {
                assert_eq!(
                    owner.reset(request("changed_reason")).await.unwrap(),
                    Decision::Confirmed
                );
            }
            "known_mqtt_boundary_pending" => {
                // Real MQTT-first binding runs in the subscriber suite.
                assert_eq!(case["expected"]["request"], "reset.replace");
            }
            _ => {
                assert!(case["expected"]["request"].is_null());
                assert_eq!(decisions(&pool).await, before);
            }
        }
        owner.release().await.unwrap();
    }
    assert_eq!(total, 7);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn prior_custody_overlap_with_history_and_same_boot_conflict(pool: PgPool) {
    seed(&pool).await;
    let owner = claim(&pool).await;
    let old = store(&owner, "old_copy", 0).await.unwrap();
    check(&owner, "overlap", "overlap_ack").await;
    check(&owner, "replace", "replace_ack").await;
    assert!(store(&owner, "queued_during_hold", 0).await.is_none());
    store(&owner, "queued_during_hold", 42).await.unwrap();
    check(&owner, "replace", "replace_ack").await;
    check(&owner, "changed_reason", "changed_reason_ack").await;
    assert_eq!(store(&owner, "old_copy", 0).await, Some(old));
    assert_eq!(decisions(&pool).await, 3);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn repeat_after_power_cut_late_confirmation_and_newer_supersedes(pool: PgPool) {
    seed(&pool).await;
    let retired = claim(&pool).await;
    store(&retired, "old_copy", 0).await.unwrap();
    let declaration = request("replace");
    let lost = retired.reset(declaration).await.unwrap();
    let live = claim(&pool).await;
    assert!(retired.reset_guard(declaration, lost).await.is_err());
    assert!(retired.reset(request("newer")).await.is_err());
    check(&live, "replace", "replace_ack").await;
    assert_eq!(decisions(&pool).await, 1);
    check(&live, "newer", "newer_ack").await;
    assert!(live.reset_guard(declaration, lost).await.is_err());
    check(&live, "replace", "old_ack").await;
    check(&live, "newer", "newer_ack").await;
    assert_eq!(decisions(&pool).await, 3);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn both_queues_and_other_queue_progress(pool: PgPool) {
    seed(&pool).await;
    let owner = claim(&pool).await;
    store(&owner, "unaffected_event", 0).await.unwrap();
    check(&owner, "replace", "replace_ack").await;
    // The attributed EVENT now prevents reclassification, independently.
    assert_eq!(
        owner.reset(request("event_reset")).await.unwrap(),
        Decision::Conflict
    );
    store(&owner, "queued_during_hold", 42).await.unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn overlapping_declarations_serialize_once_per_queue(pool: PgPool) {
    seed(&pool).await;
    let owner = claim(&pool).await;
    let (a, b, c) = tokio::join!(
        owner.reset(request("replace")),
        owner.reset(request("event_reset")),
        owner.reset(request("replace"))
    );
    for outcome in [a, b, c] {
        assert_eq!(outcome.unwrap(), Decision::Confirmed);
    }
    assert_eq!(decisions(&pool).await, 2);
    store(&owner, "queued_during_hold", 42).await.unwrap();
    store(&owner, "new_event_zero", 42).await.unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn temporary_failure_and_only_newest_known(pool: PgPool) {
    seed(&pool).await;
    let owner = claim(&pool).await;
    sqlx::query("ALTER VIEW ingestion.queue_boundaries RENAME TO unavailable")
        .execute(&pool)
        .await
        .unwrap();
    assert!(owner.reset(request("replace")).await.is_err());
    assert_eq!(decisions(&pool).await, 0);
    sqlx::query("ALTER VIEW ingestion.unavailable RENAME TO queue_boundaries")
        .execute(&pool)
        .await
        .unwrap();
    let live = claim(&pool).await;
    check(&live, "newer", "newer_ack").await;
    check(&live, "replace", "old_ack").await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn wire_retries_after_commit_failure_and_lost_ack(pool: PgPool) {
    seed(&pool).await;
    timeout(Duration::from_secs(40), async {
        let (first, mut peer) = start(&pool).await;
        assert!(exchange(&mut peer, "hello", "welcome").await);
        sqlx::query(include_str!("refuse.sql"))
            .execute(&pool)
            .await
            .unwrap();
        peer.write_all(&reset("replace")).await.unwrap();
        assert!(exchange(&mut peer, "ping", "pong").await);
        assert_eq!(decisions(&pool).await, 0);
        sqlx::query("DROP TRIGGER refuse_reset ON ingestion.tcp_queue_resets")
            .execute(&pool)
            .await
            .unwrap();
        peer.write_all(&reset("replace")).await.unwrap();
        let mut partial = [0; 3];
        peer.read_exact(&mut partial).await.unwrap();
        assert_eq!(decisions(&pool).await, 1);
        drop(peer);
        stop(first).await;
        let (second, mut peer) = start(&pool).await;
        assert!(exchange(&mut peer, "hello", "welcome").await);
        let mut pair = reset("replace");
        pair.extend(reset("event_reset"));
        peer.write_all(&pair).await.unwrap();
        for ack in ["replace_ack", "event_reset_ack"] {
            let mut actual = [0; 30];
            peer.read_exact(&mut actual).await.unwrap();
            assert_eq!(actual.as_slice(), reset(ack));
        }
        assert_eq!(decisions(&pool).await, 2);
        stop(second).await;
    })
    .await
    .unwrap();
}

#[test]
fn illegal_controls_and_retired_completions_cannot_release_an_ack() {
    use fleetiq_ingestion::tcp_session::{Effect, End, Event, Profile, Reply, Session};
    use std::num::NonZeroU64;
    let make = || Session::new(NonZeroU64::MIN, Profile::Control);
    let active = || {
        let mut s = make();
        let auth = s.step(0, Event::Bytes(&vector("hello")))[0]
            .ticket()
            .unwrap();
        let welcome = s.step(1, Event::Authorized(auth, Some(NonZeroU64::MIN)))[0]
            .ticket()
            .unwrap();
        assert_eq!(s.step(2, Event::Written(welcome)), []);
        s
    };
    assert_eq!(
        make().step(0, Event::Bytes(&reset("replace"))),
        [Effect::Close(End::Invalid)]
    );
    for name in [
        "bad_queue",
        "bad_reason",
        "zero_boot",
        "nonzero_first",
        "short_body",
        "extra_byte",
        "two_items",
        "unknown_status",
        "short_ack",
        "replace_ack",
    ] {
        assert_eq!(
            active().step(3, Event::Bytes(&reset(name))),
            [Effect::Close(End::Invalid)],
            "{name}"
        );
    }
    let mut s = active();
    let mut bytes = reset("replace");
    bytes.extend(reset("event_reset"));
    let first = s.step(3, Event::Bytes(&bytes))[0].ticket().unwrap();
    let second = s.step(4, Event::Decided(first, None))[0].ticket().unwrap();
    assert_eq!(
        s.step(5, Event::Decided(first, Some(Decision::Confirmed))),
        []
    );
    let ack = s.step(6, Event::Decided(second, Some(Decision::Confirmed)));
    assert!(
        matches!(ack.as_slice(),[Effect::Write(_,Some(_),Reply::Reset(req,Decision::Confirmed))] if *req==request("event_reset"))
    );
    assert_eq!(
        s.step(7, Event::Replaced),
        [
            Effect::Cancel(ack[0].ticket().unwrap()),
            Effect::Close(End::Replaced)
        ]
    );
    assert_eq!(s.step(8, Event::Written(ack[0].ticket().unwrap())), []);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn late_record_and_reset_cannot_both_claim_the_old_period(pool: PgPool) {
    seed(&pool).await;
    let owner = claim(&pool).await;
    let req = request("replace");
    assert!(owner.reset_guard(req, Decision::Confirmed).await.is_err());
    let (decision, work) = tokio::join!(owner.reset(req), store(&owner, "queued_during_hold", 0));
    match decision.unwrap() {
        Decision::Confirmed => {
            assert!(work.is_none());
            store(&owner, "queued_during_hold", 42).await.unwrap();
        }
        Decision::Conflict => assert_eq!(
            Some(work.unwrap()),
            store(&owner, "queued_during_hold", 0).await
        ),
        Decision::Superseded => panic!("no later declaration"),
    }
    let init = Declaration::parse(&[1, 1, 0, 0, 0, 50, 0, 0, 0, 0]).unwrap();
    assert_eq!(owner.reset(init).await.unwrap(), Decision::Conflict);
}
