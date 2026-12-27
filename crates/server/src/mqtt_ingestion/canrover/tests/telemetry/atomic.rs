//! Interrupt the real transaction, including its deferred commit boundary.
use super::*;

async fn empty(pool: &PgPool) {
    assert_eq!(counts(pool).await, (0, 0, 0, 0));
    let n = sqlx::query_scalar!(
        r#"
        SELECT (
                SELECT count(*)
                FROM ingestion.canrover_outcomes) + (
                SELECT count(*)
                FROM ingestion.canrover_normalisations) + (
                SELECT count(*)
                FROM ingestion.canrover_outbox) AS "n!"
        "#
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(n, 0);
    quarantine::assert_no_damage(pool).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn every_write_and_outer_commit_must_succeed_before_either_live_effect(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    sqlx::raw_sql(indoc::indoc! {r"
    CREATE TABLE interruption (
        stage text NOT NULL
    );

    CREATE SEQUENCE reached;

    CREATE FUNCTION interrupt_turn ()
        RETURNS TRIGGER
        LANGUAGE plpgsql
        AS $$
    BEGIN
        IF (
            SELECT stage
            FROM interruption) = TG_ARGV[0] THEN
            PERFORM nextval('reached');
            RAISE EXCEPTION 'synthetic write interrupted';
        END IF;
        RETURN NEW;
    END
    $$;

    CREATE TRIGGER interrupt_claim
        AFTER INSERT ON ingestion.canrover_outcomes
        FOR EACH ROW
        EXECUTE FUNCTION interrupt_turn ('claim');

    CREATE TRIGGER interrupt_raw
        AFTER INSERT ON ingestion.accepted_messages
        FOR EACH ROW
        EXECUTE FUNCTION interrupt_turn ('raw');

    CREATE TRIGGER interrupt_evidence
        AFTER INSERT ON ingestion.canrover_events
        FOR EACH ROW
        EXECUTE FUNCTION interrupt_turn ('evidence');

    CREATE TRIGGER interrupt_revision
        AFTER INSERT ON ingestion.canrover_normalisations
        FOR EACH ROW
        EXECUTE FUNCTION interrupt_turn ('revision');

    CREATE TRIGGER interrupt_telemetry
        AFTER INSERT ON ingestion.canrover_outbox
        FOR EACH ROW
        WHEN (NEW.kind = 'tlm')
        EXECUTE FUNCTION interrupt_turn ('tlm');

    CREATE TRIGGER interrupt_alarm
        AFTER INSERT ON ingestion.canrover_outbox
        FOR EACH ROW
        WHEN (NEW.kind = 'alm')
        EXECUTE FUNCTION interrupt_turn ('alm');

    CREATE TRIGGER interrupt_event
        AFTER INSERT ON ingestion.canrover_outbox
        FOR EACH ROW
        WHEN (NEW.kind = 'evt')
        EXECUTE FUNCTION interrupt_turn ('evt');

    CREATE CONSTRAINT TRIGGER interrupt_commit
        AFTER INSERT ON ingestion.canrover_normalisations DEFERRABLE INITIALLY DEFERRED
        FOR EACH ROW
        EXECUTE FUNCTION interrupt_turn ('commit');
    "})
    .execute(&pool)
    .await
    .unwrap();
    let raw = batch(1, 4);
    for (i, stage) in [
        "claim", "raw", "evidence", "revision", "tlm", "alm", "evt", "commit", "success",
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query("INSERT INTO interruption VALUES ( $1)")
            .bind(stage)
            .execute(&pool)
            .await
            .unwrap();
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
        let result = live.commit(input(&raw, LIVE, 1, 50)).await;
        if stage == "success" {
            assert_eq!(result.unwrap().1.unwrap(), receipt());
            winner(&pool, &raw, false, 1).await;
        } else {
            assert_eq!(result.unwrap_err(), Unavailable, "{stage}");
            // PostgreSQL sequence increments survive transaction abort.
            let reached: i64 = sqlx::query_scalar("SELECT last_value FROM reached")
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(reached, i64::try_from(i + 1).unwrap());
            empty(&pool).await;
        }
        sqlx::query("DELETE FROM interruption")
            .execute(&pool)
            .await
            .unwrap();
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn history_retry_waits_for_the_live_outbox_and_cannot_repeat_it(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut a = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut b = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut first = with_worker(&pool, &mut a, &mapping, &policy, reject_snapshot, &ModeFour);
    let mut second = with_worker(&pool, &mut b, &mapping, &policy, reject_snapshot, &ModeFour);
    first.records = telemetry();
    second.records = telemetry();
    first.subscribed(false).await.unwrap();
    second.subscribed(true).await.unwrap();
    let (controller, holder) = block_outbox(&pool).await;
    let raw = batch(1, 4);
    let history = backlog();
    tokio::time::timeout(Duration::from_secs(20), async {
        let live = first.commit(input(&raw, LIVE, 0, 50));
        let hist = second.commit(input(&history, HIST, 1, 60));
        tokio::pin!(live, hist);
        let writer = tokio::select! {
            _result = &mut live => panic!("live copy returned before its outbox"),
            pid = blocked(&pool, holder, "relation") => pid,
        };
        tokio::select! {
            _result = &mut live => panic!("premature live result"),
            _result = &mut hist => panic!("premature history result"),
            _pid = blocked(&pool, writer, "transactionid") => {}
        }
        empty(&pool).await;
        controller.commit().await.unwrap();
        let (one, two) = tokio::join!(live, hist);
        assert!(one.unwrap().1.is_none());
        assert_eq!(two.unwrap().1.unwrap(), receipt());
    })
    .await
    .expect("competing copies should resolve under the original identity");
    winner(&pool, &raw, false, 0).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn cancellation_inside_commit_needs_fresh_authority_to_confirm(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    sqlx::raw_sql(indoc::indoc! {r"
    CREATE FUNCTION park_turn ()
        RETURNS TRIGGER
        LANGUAGE plpgsql
        AS $$
    BEGIN
        PERFORM pg_advisory_xact_lock(766);
        RETURN NEW;
    END
    $$;

    CREATE CONSTRAINT TRIGGER park_turn
        AFTER INSERT ON ingestion.canrover_normalisations DEFERRABLE INITIALLY DEFERRED
        FOR EACH ROW
        EXECUTE FUNCTION park_turn ();
    "})
    .execute(&pool)
    .await
    .unwrap();
    let mut controller = pool.begin().await.unwrap();
    sqlx::query!("SELECT pg_advisory_xact_lock(766)")
        .execute(&mut *controller)
        .await
        .unwrap();
    let holder = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
        .fetch_one(&mut *controller)
        .await
        .unwrap();
    let raw = batch(1, 4);
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
        let mut first = with_worker(&pool, &mut host, &mapping, &policy, reject_snapshot, &ModeFour);
        first.records = telemetry();
        first.subscribed(false).await.unwrap();
        tokio::select! {
            _result = first.commit(input(&raw, LIVE, 1, 50)) => panic!("premature result during commit"),
            _pid = blocked(&pool, holder, "advisory") => {}
        }
        drop(first);
        empty(&pool).await;
        controller.commit().await.unwrap();
        sqlx::query!("SELECT pg_advisory_xact_lock(766)")
            .execute(&pool)
            .await
            .unwrap();
        winner(&pool, &raw, false, 1).await;
        let mut next = with_worker(&pool, &mut host, &mapping, &policy, reject_snapshot, &ModeFour);
        next.records = telemetry();
        next.subscribed(true).await.unwrap();
        let (proof, reply) = next.commit(input(&backlog(), HIST, 1, 100)).await.unwrap();
        assert_eq!(reply.unwrap(), receipt());
        sqlx::query!("UPDATE metadata.tenants SET is_active = FALSE WHERE tenant_id = 'tenant-a'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(next.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
        assert!(next.authorize(&proof, Effect::Settle(HIST)).await.is_err());
        winner(&pool, &raw, false, 1).await;
    })
    .await
    .expect("in-flight commit must resolve before reauthorization");
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn omitted_guest_outputs_cannot_commit_or_confirm_a_valid_batch(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = connection(&pool, &mut host, &mapping, &policy);
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let raw = batch(1, 4);
    assert!(live.commit(input(&raw, LIVE, 1, 50)).await.is_err());
    empty(&pool).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn publication_damage_keeps_the_alert_without_claiming_the_key(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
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
    let raw = batch(1, 4);
    let (proof, reply) = live.commit(input(&raw, HIST, 1, 40)).await.unwrap();
    assert!(reply.is_none());
    assert!(live.authorize(&proof, Effect::Receipt(ACK)).await.is_err());
    live.authorize(&proof, Effect::Settle(HIST)).await.unwrap();
    let alert = sqlx::query_scalar!(
        r"
        SELECT payload
        FROM ingestion.canrover_quarantine
            JOIN ingestion.canrover_operator_alerts USING (tenant_id, delivery_id)
        WHERE reason = 'publication'
            AND message_id IS NULL
            AND status = 'pending'
        "
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(alert, raw);
    assert_eq!(outbox(&pool).await, [] as [serde_json::Value; 0]);
    assert_eq!(
        live.commit(input(&raw, LIVE, 1, 50))
            .await
            .unwrap()
            .1
            .unwrap(),
        receipt()
    );
    winner(&pool, &raw, false, 1).await;
}

async fn block_outbox(pool: &PgPool) -> (sqlx::Transaction<'static, sqlx::Postgres>, i32) {
    let mut controller = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE ingestion.canrover_outbox IN SHARE MODE")
        .execute(&mut *controller)
        .await
        .unwrap();
    let holder = sqlx::query_scalar!("SELECT pg_backend_pid() AS \"pid!\"")
        .fetch_one(&mut *controller)
        .await
        .unwrap();
    (controller, holder)
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn suspension_while_writing_the_outbox_rolls_back_the_whole_turn(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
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
    let (mut controller, holder) = block_outbox(&pool).await;
    let raw = batch(1, 4);
    tokio::time::timeout(Duration::from_secs(20), async {
        let pending = live.commit(input(&raw, LIVE, 1, 50));
        tokio::pin!(pending);
        tokio::select! {
            _result = &mut pending => panic!("confirmed without the outbox"),
            _pid = blocked(&pool, holder, "relation") => {}
        }
        sqlx::query!("UPDATE metadata.tenants SET is_active = FALSE WHERE tenant_id = 'tenant-a'")
            .execute(&mut *controller)
            .await
            .unwrap();
        controller.commit().await.unwrap();
        assert_eq!(pending.await.unwrap_err(), Rejected);
    })
    .await
    .expect("authority must be rechecked after staging the outbox");
    empty(&pool).await;
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn committed_revision_is_immutable_tenant_owned_and_outside_application_work(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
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
    let raw = batch(1, 4);
    live.commit(input(&raw, LIVE, 1, 50)).await.unwrap();
    for statement in [
        "DELETE FROM ingestion.canrover_normalisations",
        "DELETE FROM ingestion.canrover_outbox",
        "UPDATE ingestion.canrover_normalisations SET equipment = '[]'",
        "UPDATE ingestion.canrover_outbox SET ordinal = 3",
    ] {
        let error = sqlx::query(statement).execute(&pool).await.unwrap_err();
        assert_eq!(
            error.as_database_error().unwrap().code().as_deref(),
            Some("23514")
        );
    }
    let error = sqlx::query(indoc::indoc! {r"
            INSERT INTO ingestion.canrover_outbox (
                tenant_id,
                message_id,
                ordinal,
                kind,
                body)
            SELECT 'tenant-b',
                message_id,
                ordinal,
                kind,
                body
            FROM ingestion.canrover_outbox
            "})
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(
        error.as_database_error().unwrap().code().as_deref(),
        Some("23514")
    );
    let error = sqlx::query(indoc::indoc! {r"
        INSERT INTO ingestion.canrover_normalisations (
            tenant_id,
            message_id,
            catalogue,
            context,
            equipment,
            revision,
            message_count)
        SELECT 'tenant-b',
            message_id,
            catalogue,
            context,
            equipment,
            revision,
            message_count
        FROM ingestion.canrover_normalisations
        "})
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(
        error.as_database_error().unwrap().constraint(),
        Some("fk_canrover_normalisation_event")
    );
    let error = sqlx::query(indoc::indoc! {r"
        INSERT INTO ingestion.canrover_application_work (
            tenant_id,
            message_id,
            status)
        SELECT tenant_id,
            message_id,
            'pending'
        FROM ingestion.canrover_events
        "})
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(
        error.as_database_error().unwrap().constraint(),
        Some("fk_canrover_application_work_event")
    );
    winner(&pool, &raw, false, 1).await;
}
