mod corrections;
mod upgrade;
use super::*;
use fleetiq_ingestion::mqtt::canrover::Norm;

async fn provision_sender(pool: &PgPool) -> (Mapping, BrokerPolicy) {
    let (mut mapping, mut policy) = provision(pool).await;
    for (norm, suffix) in [
        (Norm::Telemetry, "tlm"),
        (Norm::Alarm, "alm"),
        (Norm::Event, "evt"),
    ] {
        mapping.norm.insert(norm);
        policy.grants.push(Grant {
            peer: mapping.normaliser.clone(),
            topic: format!("fms/v1/demo/norm/CR1-000017/{suffix}"),
            access: Access::Publish,
        });
    }
    (mapping, policy)
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn restart_resends_only_the_unconfirmed_head_under_the_new_generation(pool: PgPool) {
    let (mapping, policy) = provision_sender(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &ModeFour,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let session = live.session.as_ref().unwrap();
    let diagnostics = PostgresIngestionDiagnostics::new(pool.clone());
    let first = diagnostics
        .begin_canrover_connection(live.host.adapter_permit(session).unwrap())
        .await
        .unwrap();
    first
        .subscribed(live.host.adapter_permit(session).unwrap())
        .await
        .unwrap();
    for sequence in [2, 1] {
        let (_, receipt) = live
            .commit(input(&batch(sequence, 4), LIVE, 0, 50))
            .await
            .unwrap();
        assert!(receipt.is_none());
    }
    let permit = || {
        live.host
            .adapter_permit(live.session.as_ref().unwrap())
            .unwrap()
    };
    let app = super::super::diagnostics::operator(&pool).await;
    let read = async || super::super::diagnostics::read(&app, "tenant-a").await;
    let before = read().await;
    assert_eq!(before["outbox_head"]["record"]["sequence"], 2);
    assert_eq!(
        before["outbox_head"].get("loss_event_ms"),
        Some(&serde_json::Value::Null)
    );
    assert_eq!(before["outbox_head"]["revision"], 1);
    assert_eq!(before["outbox_head"]["acknowledged"], 0);
    assert_eq!(before["outbox_head"]["total"], 3);
    let interrupted = first.pending(permit()).await.unwrap().unwrap();
    assert_eq!(interrupted.topic(), "fms/v1/demo/norm/CR1-000017/tlm");
    assert_eq!(interrupted.body()["sq"], 2);
    let next = diagnostics
        .begin_canrover_connection(permit())
        .await
        .unwrap();
    next.subscribed(permit()).await.unwrap();
    assert!(interrupted.acknowledge().await.is_err());
    assert!(first.pending(permit()).await.is_err());
    let duplicate = next.pending(permit()).await.unwrap().unwrap();
    for (suffix, key, value) in [
        ("tlm", "sq", 2),
        ("alm", "aid", 1),
        ("evt", "sev", 1),
        ("tlm", "sq", 1),
        ("alm", "aid", 1),
    ] {
        let pending = next.pending(permit()).await.unwrap().unwrap();
        assert_eq!(
            pending.topic(),
            format!("fms/v1/demo/norm/CR1-000017/{suffix}")
        );
        assert_eq!(pending.body()[key], value);
        pending.acknowledge().await.unwrap();
        if suffix == "tlm" {
            assert_eq!(read().await["outbox_head"]["acknowledged"], 1);
        }
    }
    assert_eq!(
        read().await.get("outbox_head"),
        Some(&serde_json::Value::Null)
    );
    assert!(duplicate.acknowledge().await.is_err());
    assert!(next.pending(permit()).await.unwrap().is_none());
    assert_eq!(counts(&pool).await, (2, 2, 0, 0));
    assert_eq!(outbox(&pool).await.len(), 5);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn unknown_ids_keep_the_reserved_event_time_after_an_off_profile_clock_regression(
    pool: PgPool,
) {
    let (mapping, policy) = provision_sender(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &ModeFour,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    live.commit(input(&batch(1, 4), LIVE, 1, 50)).await.unwrap();
    let mut second = batch(2, 4);
    let can_id = second.windows(3).position(|k| k == [0x19, 5, 1]).unwrap();
    second[can_id + 2] = 2;
    live.commit(Delivery {
        topic: LIVE,
        ..delivery(&second, 200)
    })
    .await
    .unwrap();
    let permit = || {
        live.host
            .adapter_permit(live.session.as_ref().unwrap())
            .unwrap()
    };
    let sender = PostgresIngestionDiagnostics::new(pool.clone())
        .begin_canrover_connection(permit())
        .await
        .unwrap();
    sender.subscribed(permit()).await.unwrap();
    let mut events = Vec::new();
    while let Some(pending) = sender.pending(permit()).await.unwrap() {
        let body = pending.body();
        normaliser::encode(body).unwrap();
        if body["k"] == "data.unknown_id" {
            let at = body["t"].as_u64().unwrap();
            assert_eq!(body["tq"], serde_json::json!({"src":"est","lo":at,"hi":at}));
            events.push(at);
        }
        pending.acknowledge().await.unwrap();
    }
    assert_eq!(events, [BASE + 50, BASE + 51]);
}

struct Unsynced;

impl BootTurn for Unsynced {
    async fn execute(
        &self,
        release: &ProtocolPackageRelease,
        payload: &[u8],
    ) -> Result<(LiveRequest, LiveDisposition), Failure> {
        let (request, mut disposition) = EmptyTurn.execute(release, payload).await?;
        if payload.starts_with(&[0xa7])
            && let LiveDisposition::Processed(response) = &mut disposition
        {
            response.turn.as_mut().unwrap().outputs.push(
                serde_json::from_value(serde_json::json!({
                    "endpoint":"a1","signal":"battery.mode","value":{"Integer":4},
                    "unit":"1","time":null,"quality":"good"
                }))
                .unwrap(),
            );
        }
        Ok((request, disposition))
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn alarm_and_revision_keep_the_original_anchor_when_an_e_number_recurs(pool: PgPool) {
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
    let mut witness =
        hex(include_str!("../../../../../../canrover/tests/fixtures/anchor.hex").trim());
    let batch = hex(concat!(
        "a7616219019c617081a36166818419040400410401636275730063737263626131",
        "626d300a626d7463746c6d62707682010062737102627471a163737263646e6f6e65"
    ));
    live.commit(delivery(&witness, BASE)).await.unwrap();
    live.commit(input(&batch, LIVE, 0, 50)).await.unwrap();
    witness[5] = 0x9d;
    witness[13] = 0x9d;
    let age = witness.windows(4).position(|k| k == b"cage").unwrap();
    witness[age + 4] = 2;
    live.commit(delivery(&witness, BASE + 50)).await.unwrap();

    let permit = || {
        live.host
            .adapter_permit(live.session.as_ref().unwrap())
            .unwrap()
    };
    let sender = PostgresIngestionDiagnostics::new(pool.clone())
        .begin_canrover_connection(permit())
        .await
        .unwrap();
    sender.subscribed(permit()).await.unwrap();
    for kind in ["tlm", "alm"] {
        let pending = sender.pending(permit()).await.unwrap().unwrap();
        assert_eq!(pending.body()["mt"], kind);
        assert_eq!(
            pending.body()["tq"],
            serde_json::json!({"src":"gnss","age":1})
        );
        pending.acknowledge().await.unwrap();
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn ownership_is_checked_before_publication_and_again_before_advancing(pool: PgPool) {
    let (mapping, policy) = provision_sender(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &ModeFour,
    );
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    live.commit(input(&batch(1, 4), LIVE, 1, 50)).await.unwrap();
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
    let mut removed = mapping.clone();
    removed.norm.remove(&Norm::Telemetry);
    let mut revoked = policy.clone();
    revoked.grants.retain(|g| !g.topic.ends_with("/tlm"));
    let mut changed = mapping.clone();
    changed.org = "next".into();
    let mut redirected = policy.clone();
    for grant in &mut redirected.grants {
        grant.topic = grant.topic.replace("/demo/", "/next/");
    }
    let diagnostics = PostgresIngestionDiagnostics::new(pool.clone());
    for (assignment, grants) in [
        (&second, &policy),
        (&removed, &revoked),
        (&changed, &redirected),
        (&mapping, &policy),
    ] {
        let mut other = Commissioning::new("lab".into(), vec![]).unwrap();
        let mut owner = connection(&pool, &mut other, assignment, grants);
        owner.subscribed(true).await.unwrap();
        let permit = || {
            owner
                .host
                .adapter_permit(owner.session.as_ref().unwrap())
                .unwrap()
        };
        let sender = diagnostics
            .begin_canrover_connection(permit())
            .await
            .unwrap();
        sender.subscribed(permit()).await.unwrap();
        if assignment == &second {
            assert!(sender.pending(permit()).await.unwrap().is_none());
        } else if assignment == &mapping {
            let item = sender.pending(permit()).await.unwrap().unwrap();
            assert_eq!(item.body()["sq"], 1);
            sqlx::query!(
                "UPDATE metadata.tenants SET is_active = FALSE WHERE tenant_id = 'tenant-a'"
            )
            .execute(&pool)
            .await
            .unwrap();
            assert!(item.acknowledge().await.is_err());
            assert!(sender.pending(permit()).await.is_err());
        } else {
            assert!(sender.pending(permit()).await.is_err());
        }
    }
    assert_eq!(
        sqlx::query_scalar!("SELECT ordinal FROM ingestion.canrover_publications")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    for invalid in [
        "UPDATE ingestion.canrover_publications SET ordinal = 2",
        "UPDATE ingestion.canrover_publications SET tenant_id = 'tenant-b', ordinal = 1",
        "DELETE FROM ingestion.canrover_publications",
    ] {
        let error = sqlx::query(invalid).execute(&pool).await.unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("23514")
        );
    }
}
