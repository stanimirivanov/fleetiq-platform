//! PostgreSQL export admission, exact-key reconciliation, and reservation settlement.
#![cfg(test)]

use fleetiq_domain::{
    ActorId, AssetId, DefinitionVersion, PropertyDefinitionId, PropertyDefinitionRef, SignalTarget,
    TenantId,
};
use fleetiq_history::{
    StoredPropertyChange,
    exports::{
        EXPORT_BYTES, ExportCodec, ExportFailure, ExportKey, ExportRequest, ExportStatus,
        ExportTicket,
    },
    lifecycle::{BudgetAdmission, LifecyclePolicy, LifecycleSettings},
};
use fleetiq_postgres::{
    PostgresExports, PostgresHistoryBudgets, PostgresLifecyclePolicyRepository,
};
use sqlx::PgPool;
use std::{
    error::Error,
    sync::{Mutex, mpsc},
    time::Duration,
};
use tokio::{sync::oneshot, task::JoinHandle};

const CAPTURE_WAIT: Duration = Duration::from_secs(10);

struct TestCodec;

impl ExportCodec for TestCodec {
    fn encode(&self, _: &TenantId, _: &[StoredPropertyChange]) -> Result<Vec<u8>, ExportFailure> {
        Ok(b"frozen selection".to_vec())
    }

    fn decode(&self, _: &TenantId, _: &[u8]) -> Result<Vec<StoredPropertyChange>, ExportFailure> {
        Err(ExportFailure::Coverage)
    }
}

async fn setup(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    sqlx::raw_sql(include_str!("property_history/topology.sql"))
        .execute(pool)
        .await?;
    PostgresLifecyclePolicyRepository::new(pool.clone())
        .append(
            &TenantId::new("tenant-a")?,
            &ActorId::new("operator-a")?,
            0,
            LifecycleSettings::Configured(LifecyclePolicy::new(7, 30, 2, 2 * EXPORT_BYTES)?),
        )
        .await?;
    Ok(())
}

fn request(end: i64) -> ExportRequest {
    ExportRequest::new(
        TenantId::new("tenant-a").unwrap(),
        SignalTarget::new(
            AssetId::new("asset-a").unwrap(),
            PropertyDefinitionRef::new(
                PropertyDefinitionId::new("electrical.voltage").unwrap(),
                DefinitionVersion::new(1).unwrap(),
            ),
        ),
        0,
        end,
        None,
    )
    .unwrap()
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn committed_export_returns_ticket_even_when_redundant_release_would_fail(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    setup(&pool).await?;
    // The creation transaction deletes a live reservation. Only a later no-op
    // delete after a job exists trips this fault in the request path.
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION history.reject_empty_reservation_delete ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            IF NOT EXISTS (
                SELECT 1
                FROM deleted_reservations)
                AND EXISTS (
                    SELECT 1
                    FROM history.export_jobs) THEN
                RAISE EXCEPTION 'fixture redundant reservation release';
        END IF;
            RETURN NULL;
        END;
        $$;

        CREATE TRIGGER reject_empty_reservation_delete
            AFTER DELETE ON history.work_reservations REFERENCING OLD TABLE AS deleted_reservations
            FOR EACH STATEMENT
            EXECUTE FUNCTION history.reject_empty_reservation_delete ();
        " })
    .execute(&pool)
    .await?;

    let exports = PostgresExports::new(pool);
    let req = request(3000);
    let key = ExportKey::new("committed-export")?;
    let result = exports.request(&key, &req, &TestCodec).await;
    let retry = exports.request(&key, &req, &TestCodec).await?;
    assert_eq!(
        exports.status(req.tenant(), retry).await?,
        ExportStatus::Pending
    );
    assert_eq!(result, Ok(retry));
    Ok(())
}

struct PausedCodec {
    entered: Mutex<Option<oneshot::Sender<()>>>,
    resume: Mutex<mpsc::Receiver<()>>,
    failure: Option<ExportFailure>,
}

impl ExportCodec for PausedCodec {
    fn encode(
        &self,
        tenant: &TenantId,
        rows: &[StoredPropertyChange],
    ) -> Result<Vec<u8>, ExportFailure> {
        self.entered
            .lock()
            .unwrap()
            .take()
            .unwrap()
            .send(())
            .unwrap();
        self.resume
            .lock()
            .unwrap()
            .recv_timeout(CAPTURE_WAIT)
            .unwrap();
        match self.failure {
            Some(error) => Err(error),
            None => TestCodec.encode(tenant, rows),
        }
    }

    fn decode(
        &self,
        tenant: &TenantId,
        bytes: &[u8],
    ) -> Result<Vec<StoredPropertyChange>, ExportFailure> {
        TestCodec.decode(tenant, bytes)
    }
}

async fn pause_after_capture(
    pool: &PgPool,
    key: &ExportKey,
    req: &ExportRequest,
    failure: Option<ExportFailure>,
) -> (
    mpsc::Sender<()>,
    JoinHandle<Result<ExportTicket, ExportFailure>>,
) {
    let (entered, captured) = oneshot::channel();
    let (resume, permit) = mpsc::channel();
    let codec = PausedCodec {
        entered: Mutex::new(Some(entered)),
        resume: Mutex::new(permit),
        failure,
    };
    let runtime = tokio::runtime::Handle::current();
    let exports = PostgresExports::new(pool.clone());
    let key = key.clone();
    let req = req.clone();
    // Encoding is synchronous and capture has already ended its read transaction
    // when the codec starts. Another request can acquire the tenant lock.
    let task =
        tokio::task::spawn_blocking(move || runtime.block_on(exports.request(&key, &req, &codec)));
    tokio::time::timeout(CAPTURE_WAIT, captured)
        .await
        .unwrap()
        .unwrap();
    (resume, task)
}

async fn assert_one_export_charge(pool: &PgPool, tenant: &TenantId) -> Result<(), sqlx::Error> {
    let budgets = PostgresHistoryBudgets::new(pool.clone());
    let BudgetAdmission::Reserved(reservation) = budgets.reserve(tenant, EXPORT_BYTES).await?
    else {
        panic!("one slot and one export-sized allowance should be available");
    };
    assert_eq!(budgets.reserve(tenant, 1).await?, BudgetAdmission::Denied);
    budgets.release(tenant, reservation).await
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn concurrent_exact_requests_converge_and_release_the_surplus(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    setup(&pool).await?;
    let exports = PostgresExports::new(pool.clone());
    let req = request(3000);
    let key = ExportKey::new("exact-key")?;
    let (resume, losing) = pause_after_capture(&pool, &key, &req, None).await;

    let winning = exports.request(&key, &req, &TestCodec).await?;
    resume.send(())?;
    assert_eq!(losing.await??, winning);
    assert_one_export_charge(&pool, req.tenant()).await?;
    Ok(())
}

async fn reject_surplus_release(pool: &PgPool) -> Result<(), sqlx::Error> {
    // Permit the creation transaction to settle its own charge, but simulate
    // failure releasing another live reservation after its winner commits.
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION history.reject_surplus_release ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            IF OLD.expires_at > clock_timestamp() AND EXISTS (
                SELECT 1
                FROM history.export_jobs
                WHERE tenant_id = OLD.tenant_id AND admitted_by <> OLD.reservation_id) THEN
                RAISE EXCEPTION 'fixture surplus reservation release';
            END IF;
            RETURN OLD;
        END;
        $$;

        CREATE TRIGGER reject_surplus_release
            BEFORE DELETE ON history.work_reservations
            FOR EACH ROW
            EXECUTE FUNCTION history.reject_surplus_release ();
        " })
    .execute(pool)
    .await?;
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn failed_capture_reconciles_exact_key_even_when_surplus_release_fails(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    setup(&pool).await?;
    reject_surplus_release(&pool).await?;
    let exports = PostgresExports::new(pool.clone());
    let budgets = PostgresHistoryBudgets::new(pool.clone());
    let req = request(3000);
    let key = ExportKey::new("recover-ticket")?;
    let (resume, losing) =
        pause_after_capture(&pool, &key, &req, Some(ExportFailure::Conflict)).await;

    let winning = exports.request(&key, &req, &TestCodec).await?;
    resume.send(())?;
    assert_eq!(losing.await?, Ok(winning));
    assert_eq!(
        budgets.reserve(req.tenant(), 1).await?,
        BudgetAdmission::Denied
    );

    // A failed cleanup leaves its slot charged until database-clock expiry.
    sqlx::query(indoc::indoc! { r"
        UPDATE
            history.work_reservations
        SET expires_at = clock_timestamp()
        WHERE tenant_id = $1
        " })
    .bind(req.tenant().as_str())
    .execute(&pool)
    .await?;
    assert!(matches!(
        budgets.reserve(req.tenant(), EXPORT_BYTES).await?,
        BudgetAdmission::Reserved(_)
    ));
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn concurrent_exact_request_keeps_its_ticket_when_surplus_release_fails(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    setup(&pool).await?;
    reject_surplus_release(&pool).await?;
    let exports = PostgresExports::new(pool.clone());
    let req = request(3000);
    let key = ExportKey::new("known-ticket")?;
    let (resume, losing) = pause_after_capture(&pool, &key, &req, None).await;

    let winning = exports.request(&key, &req, &TestCodec).await?;
    resume.send(())?;
    assert_eq!(losing.await?, Ok(winning));
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn concurrent_conflicting_request_keeps_its_typed_conflict(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    setup(&pool).await?;
    reject_surplus_release(&pool).await?;
    let exports = PostgresExports::new(pool.clone());
    let req = request(3000);
    let differing = request(1500);
    let key = ExportKey::new("conflicting-window")?;
    let (resume, losing) = pause_after_capture(&pool, &key, &differing, None).await;

    let winning = exports.request(&key, &req, &TestCodec).await?;
    resume.send(())?;
    assert_eq!(losing.await?, Err(ExportFailure::Conflict));
    assert_eq!(exports.request(&key, &req, &TestCodec).await?, winning);
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn rejected_commit_releases_its_reservation(pool: PgPool) -> Result<(), Box<dyn Error>> {
    setup(&pool).await?;
    sqlx::raw_sql(indoc::indoc! { r"
        CREATE FUNCTION history.reject_export_commit ()
            RETURNS TRIGGER
            LANGUAGE plpgsql
            AS $$
        BEGIN
            RAISE EXCEPTION 'fixture commit rejection';
        END;
        $$;

        CREATE CONSTRAINT TRIGGER reject_export_commit
            AFTER INSERT ON history.export_jobs DEFERRABLE INITIALLY DEFERRED
            FOR EACH ROW
            EXECUTE FUNCTION history.reject_export_commit ();
        " })
    .execute(&pool)
    .await?;

    let exports = PostgresExports::new(pool.clone());
    let budgets = PostgresHistoryBudgets::new(pool);
    let req = request(3000);
    let key = ExportKey::new("failed-commit")?;
    assert_eq!(
        exports.request(&key, &req, &TestCodec).await,
        Err(ExportFailure::Storage)
    );
    assert!(matches!(
        (
            budgets.reserve(req.tenant(), EXPORT_BYTES).await?,
            budgets.reserve(req.tenant(), EXPORT_BYTES).await?,
        ),
        (BudgetAdmission::Reserved(_), BudgetAdmission::Reserved(_))
    ));
    Ok(())
}
