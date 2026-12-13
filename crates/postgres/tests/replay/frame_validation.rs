use super::{
    AcceptedPayload, PendingAcceptedMessage, PendingReplayWork, PgPool, PostgresReplayRepository,
    ReplayRepository, ReplayWork, completion_effects, expire, next, pending_snapshot,
    replay_snapshot, seed,
};
use fleetiq_ingestion::{
    REPLAY_FRAME_LIMIT, ReplayEffects, ReplayExecutor, ReplayFailure, ReplayTick, ReplayWorker,
};
use fleetiq_postgres::PostgresReplayError;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn invalid_frames_are_rejected_before_durable_acceptance(pool: PgPool) {
    let work = seed(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    for frame_len in [0, REPLAY_FRAME_LIMIT + 1] {
        let invalid = with_frame_len(work.clone(), frame_len);
        assert!(
            matches!(
                repo.enqueue(&invalid).await,
                Err(PostgresReplayError::Invalid)
            ),
            "frame length {frame_len}"
        );
    }

    let rows: (i64, i64, i64) = sqlx::query_as(indoc::indoc! { r"
        SELECT (
                SELECT count(*)
                FROM ingestion.accepted_messages),
            (
                SELECT count(*)
                FROM ingestion.replay_work),
            (
                SELECT count(*)
                FROM ingestion.replay_sessions)
        " })
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(rows, (0, 0, 0));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn legacy_empty_frame_is_quarantined_only_by_the_current_lease(pool: PgPool) {
    let work = seed(&pool).await;
    let repo = PostgresReplayRepository::new(pool.clone());
    let accepted = repo.enqueue(&work).await.unwrap().unwrap();
    let lease = repo.claim().await.unwrap().unwrap();
    let (batch, state) = completion_effects().batch(&accepted).unwrap();
    assert!(repo.complete(&lease, &batch, &state).await.unwrap());
    let committed = replay_snapshot(&pool, &accepted).await.unwrap();

    let legacy = with_frame_len(next(&work, state), 0);
    insert_legacy_input(&pool, &legacy).await;
    let stale = repo.claim().await.unwrap().unwrap();
    assert!(legacy.matches(&stale.work));

    let mut expected = pending_snapshot(stale.generation);
    expected.checkpoint_sequence = committed.checkpoint_sequence;
    expected
        .checkpoint_state
        .clone_from(&committed.checkpoint_state);
    expire(&pool, &stale).await;
    assert!(
        !repo.poison(&stale).await.unwrap(),
        "an expired lease cannot quarantine work even before another claim"
    );
    assert_eq!(replay_snapshot(&pool, &stale.work).await.unwrap(), expected);

    let current = repo.claim().await.unwrap().unwrap();
    assert_eq!(current.work, stale.work);
    assert!(current.generation > stale.generation);
    expected.completion_generation = current.generation;
    assert!(!repo.poison(&stale).await.unwrap());
    assert_eq!(replay_snapshot(&pool, &stale.work).await.unwrap(), expected);

    expire(&pool, &current).await;
    let worker = ReplayWorker::new(&repo, &UnexpectedExecutor);
    assert_eq!(worker.run_once().await.unwrap(), ReplayTick::Poisoned);
    expected.completion_status = "poisoned".to_owned();
    expected.completion_generation = current.generation + 1;
    assert_eq!(replay_snapshot(&pool, &stale.work).await.unwrap(), expected);
    assert_eq!(replay_snapshot(&pool, &accepted).await.unwrap(), committed);
    assert_eq!(worker.run_once().await.unwrap(), ReplayTick::Idle);
}

struct UnexpectedExecutor;

impl ReplayExecutor for UnexpectedExecutor {
    async fn execute(&self, _: &ReplayWork) -> Result<ReplayEffects, ReplayFailure> {
        panic!("an empty stored frame must never reach the executor");
    }
}

fn with_frame_len(work: PendingReplayWork, frame_len: usize) -> PendingReplayWork {
    let message = &work.message;
    PendingReplayWork {
        message: PendingAcceptedMessage::new(
            message.id().clone(),
            message.tenant_id().clone(),
            message.device_asset_id().clone(),
            message.protocol_package().clone(),
            message.received_at(),
            AcceptedPayload::new(vec![1; frame_len]),
        ),
        ..work
    }
}

async fn insert_legacy_input(pool: &PgPool, work: &PendingReplayWork) {
    let message = &work.message;
    let tenant = message.tenant_id().as_str();
    let id = message.id().as_str();
    let mut tx = pool.begin().await.unwrap();
    // Populate the historical row directly while leaving storage guards enabled.
    sqlx::query!(
        r"
        INSERT INTO ingestion.accepted_messages (
            tenant_id,
            message_id,
            device_asset_id,
            protocol_package_id,
            protocol_package_version,
            received_at_ms,
            payload)
        VALUES (
            $1,
            $2,
            $3,
            $4,
            $5,
            $6,
            $7)
        ",
        tenant,
        id,
        message.device_asset_id().as_str(),
        message.protocol_package().id().as_str(),
        message.protocol_package().version().as_str(),
        message.received_at().get(),
        message.payload().as_bytes()
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query!(
        r"
        INSERT INTO ingestion.replay_work (
            tenant_id,
            message_id,
            session_id,
            SEQUENCE,
            pre_state)
        VALUES ($1,
            $2,
            $3,
            $4,
            $5)
        ",
        tenant,
        id,
        &work.context.session,
        i64::from(work.context.sequence),
        &work.context.pre_state
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}
