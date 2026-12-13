use super::{Reservation, Shared, State, stream};
use axum::body::{Bytes, to_bytes};
use fleetiq_domain::TenantId;
use fleetiq_history::lifecycle::BudgetAdmission;
use fleetiq_postgres::PostgresHistoryBudgets;
use futures_util::StreamExt;
use std::{
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{
    sync::{Semaphore, oneshot},
    time::Instant,
};

#[tokio::test(start_paused = true)]
async fn poisoned_transfer_expires_and_cancels_pending_release() {
    let capacity = Arc::new(Semaphore::new(1));
    let (started, release_started) = oneshot::channel();
    let release = tokio::spawn(async move {
        started.send(()).unwrap();
        std::future::pending::<()>().await;
    });
    release_started.await.unwrap();
    let shared = Shared {
        state: Mutex::new(State::Finalizing {
            release: release.abort_handle(),
            permit: capacity.clone().acquire_owned().await.unwrap(),
        }),
        deadline: Instant::now() + Duration::from_secs(5),
        watchdog: OnceLock::new(),
    };
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _state = shared.state.lock().unwrap();
        panic!("poison the transfer state while holding its lock");
    }));
    assert!(panic.is_err());

    assert!(matches!(*shared.lock_state(), State::Terminal));
    assert_eq!(capacity.available_permits(), 1);
    let release_error = tokio::time::timeout(Duration::from_secs(1), release)
        .await
        .expect("poisoning should end the pending release")
        .expect_err("the pending release should be cancelled");
    assert!(release_error.is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn unpolled_transfer_expires_and_frees_buffer_capacity() {
    let capacity = Arc::new(Semaphore::new(1));
    let bytes: Arc<[u8]> = vec![0; 131_072].into();
    let source = Arc::downgrade(&bytes);
    let body = stream(
        Bytes::from_owner(bytes),
        capacity.clone().acquire_owned().await.unwrap(),
        reservation_without_connection(),
        Instant::now() + Duration::from_secs(5),
    );
    tokio::time::advance(Duration::from_secs(6)).await;
    let _released = tokio::time::timeout(Duration::from_secs(1), capacity.acquire())
        .await
        .expect("watchdog should release the local capacity")
        .unwrap();
    assert!(source.upgrade().is_none());
    assert!(to_bytes(body, 2_097_152).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn partial_body_cannot_resume_after_deadline() {
    let capacity = Arc::new(Semaphore::new(1));
    let bytes: Arc<[u8]> = vec![0; 131_072].into();
    let source = Arc::downgrade(&bytes);
    let body = stream(
        Bytes::from_owner(bytes),
        capacity.clone().acquire_owned().await.unwrap(),
        reservation_without_connection(),
        Instant::now() + Duration::from_secs(5),
    );
    let mut data = body.into_data_stream();
    let first = data.next().await.unwrap().unwrap();
    assert_eq!(first.len(), 65_536);
    assert_eq!(capacity.available_permits(), 0);
    tokio::time::advance(Duration::from_secs(6)).await;
    let _released = tokio::time::timeout(Duration::from_secs(1), capacity.acquire())
        .await
        .expect("watchdog should release the local capacity")
        .unwrap();
    assert!(source.upgrade().is_none());
    assert!(data.next().await.unwrap().is_err());
    assert_eq!(first.first(), Some(&0));
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn blocked_final_frame_cannot_pin_global_capacity_after_deadline(pool: sqlx::PgPool) {
    let limited = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let (tenant, admission) = reserve_transfer(&pool).await;
    let held = limited.acquire().await.unwrap();
    let capacity = Arc::new(Semaphore::new(1));
    let body = stream(
        Bytes::from(vec![0; 1024]),
        capacity.clone().acquire_owned().await.unwrap(),
        Reservation::from_admission(
            PostgresHistoryBudgets::new(limited.clone()),
            tenant.clone(),
            admission,
        )
        .unwrap(),
        Instant::now() + Duration::from_secs(5),
    );
    tokio::time::pause();
    let mut data = body.into_data_stream();
    let mut next = Box::pin(data.next());
    assert!(futures_util::poll!(next.as_mut()).is_pending());
    tokio::time::advance(Duration::from_secs(6)).await;
    let _released = tokio::time::timeout(Duration::from_secs(1), capacity.acquire())
        .await
        .expect("watchdog should release the local capacity")
        .unwrap();
    assert!(next.await.unwrap().is_err());
    tokio::time::resume();
    drop(data);
    drop(held);
    limited.close().await;
    let budget = PostgresHistoryBudgets::new(pool);
    assert_eq!(
        budget.reserve(&tenant, 4_194_304).await.unwrap(),
        BudgetAdmission::Denied
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn dropped_final_frame_cancels_its_blocked_release_owner(pool: sqlx::PgPool) {
    let (tenant, admission) = reserve_transfer(&pool).await;
    let BudgetAdmission::Reserved(reservation_id) = admission else {
        panic!("test transfer should have a durable reservation");
    };
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query(
        "SELECT reservation_id FROM history.work_reservations WHERE reservation_id = $1 FOR UPDATE",
    )
    .bind(reservation_id)
    .fetch_one(&mut *blocker)
    .await
    .unwrap();
    let capacity = Arc::new(Semaphore::new(1));
    let body = stream(
        Bytes::from(vec![0; 1024]),
        capacity.acquire_owned().await.unwrap(),
        Reservation::from_admission(PostgresHistoryBudgets::new(pool.clone()), tenant, admission)
            .unwrap(),
        Instant::now() + Duration::from_secs(5),
    );
    let mut data = body.into_data_stream();
    let mut next = Box::pin(data.next());
    assert!(futures_util::poll!(next.as_mut()).is_pending());
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let waiting: bool = sqlx::query_scalar!(
                r#"
                    SELECT EXISTS (
                            SELECT 1
                            FROM pg_stat_activity
                            WHERE datname = current_database()
                                AND wait_event_type = 'Lock'
                                AND query LIKE 'DELETE FROM history.work_reservations%') AS "exists!"
                    "#
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            if waiting {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(next);
    drop(data);
    blocker.commit().await.unwrap();
    let mut barrier = pool.begin().await.unwrap();
    let retained = sqlx::query_scalar!(
        "SELECT reservation_id FROM history.work_reservations WHERE reservation_id = $1 FOR UPDATE",
        reservation_id,
    )
    .fetch_optional(&mut *barrier)
    .await
    .unwrap();
    assert_eq!(retained, Some(reservation_id));
    barrier.rollback().await.unwrap();
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn final_frame_is_delivered_after_durable_capacity_is_reusable(pool: sqlx::PgPool) {
    let (tenant, admission) = reserve_transfer(&pool).await;
    let budget = PostgresHistoryBudgets::new(pool.clone());
    let capacity = Arc::new(Semaphore::new(1));
    let bytes = Bytes::from(vec![7; 65_537]);
    let body = stream(
        bytes,
        capacity.clone().acquire_owned().await.unwrap(),
        Reservation::from_admission(PostgresHistoryBudgets::new(pool), tenant.clone(), admission)
            .unwrap(),
        Instant::now() + Duration::from_secs(5),
    );
    let mut data = body.into_data_stream();

    let first = data.next().await.unwrap().unwrap();
    assert_eq!(first.len(), 65_536);
    assert!(first.iter().all(|byte| *byte == 7));
    assert_eq!(capacity.available_permits(), 0);
    assert_eq!(
        budget.reserve(&tenant, 4_194_304).await.unwrap(),
        BudgetAdmission::Denied
    );

    assert_eq!(data.next().await.unwrap().unwrap().as_ref(), &[7]);
    assert_eq!(capacity.available_permits(), 1);
    let BudgetAdmission::Reserved(next) = budget.reserve(&tenant, 4_194_304).await.unwrap() else {
        panic!("the final frame must acknowledge release of the original reservation");
    };
    budget.release(&tenant, next).await.unwrap();
    assert!(data.next().await.is_none());
}

fn reservation_without_connection() -> Reservation {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://localhost/test")
        .unwrap();
    Reservation::from_admission(
        PostgresHistoryBudgets::new(pool),
        TenantId::new("tenant-a").unwrap(),
        BudgetAdmission::Reserved(1),
    )
    .unwrap()
}

async fn reserve_transfer(pool: &sqlx::PgPool) -> (TenantId, BudgetAdmission) {
    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO metadata.tenants
        VALUES (
            'tenant-a');

        INSERT INTO identity.actors
        VALUES (
            'operator-a');

        INSERT INTO history.lifecycle_policies (
            tenant_id,
            revision,
            actor_id,
            hot_days,
            archive_days,
            max_jobs,
            max_bytes)
        VALUES (
            'tenant-a',
            1,
            'operator-a',
            7,
            30,
            2,
            4194304)
        " })
    .execute(pool)
    .await
    .unwrap();
    let tenant = TenantId::new("tenant-a").unwrap();
    let admission = PostgresHistoryBudgets::new(pool.clone())
        .reserve(&tenant, 2_097_152)
        .await
        .unwrap();
    (tenant, admission)
}
