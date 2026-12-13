//! Explicit calculator scheduling and alert lifecycle consumption; no automatic DDL or delivery.
use fleetiq_analytics::{CalculatorPreparation, CalculatorRunError, calculate_prepared};
use fleetiq_postgres::{
    AlertProcessingError, CalculatorWorkError, PostgresAlertLifecycle,
    PostgresCalculatorPreparation, PostgresCalculatorWork, PreparationError, check_schema,
};
use std::{error::Error, fmt, future::Future, time::Duration};
use tokio::time::{sleep, timeout};

const TURN_DEADLINE: Duration = Duration::from_secs(15);
const TURN_PAUSE: Duration = Duration::from_millis(250);

/// Runs bounded durable work against a checked schema until process shutdown.
/// `DATABASE_URL` is required. Only explicitly activated configuration revisions
/// run; the transitional schedule-file option is rejected.
/// # Errors
/// Returns redacted startup errors. Individual turn failures retry through
/// durable work. Shutdown cancels both consumers before closing the shared pool.
pub async fn run_analytics_worker() -> Result<(), AnalyticsWorkerError> {
    if std::env::var_os("FLEETIQ_CALCULATOR_SCHEDULE_FILE").is_some() {
        return Err(AnalyticsWorkerError::ScheduleFileRetired);
    }
    let url =
        std::env::var("DATABASE_URL").map_err(|_| AnalyticsWorkerError::DatabaseConfiguration)?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .acquire_timeout(Duration::from_secs(3))
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query!("SET statement_timeout = '5s'")
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await
        .map_err(|_| AnalyticsWorkerError::DatabaseUnavailable)?;
    let result = async {
        check_schema(&pool)
            .await
            .map_err(|_| AnalyticsWorkerError::SchemaIncompatible)?;
        let work = PostgresCalculatorWork::new(pool.clone());
        let preparation = PostgresCalculatorPreparation::new(pool.clone());
        let alerts = PostgresAlertLifecycle::new(pool.clone());
        run_consumers(
            crate::runtime::shutdown_signal(),
            || run_calculator_turn(&work, &preparation),
            || alerts.advance_one(),
        )
        .await;
        Ok(())
    }
    .await;
    pool.close().await;
    result
}

#[derive(Debug)]
enum CalculatorTurnError {
    Queue(CalculatorWorkError),
    Preparation(PreparationError),
    Calculation(CalculatorRunError),
}

impl fmt::Display for CalculatorTurnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Queue(_) => "calculator queue turn failed",
            Self::Preparation(_) => "calculator preparation failed",
            Self::Calculation(_) => "calculator calculation failed",
        })
    }
}

impl Error for CalculatorTurnError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Queue(cause) => Some(cause),
            Self::Preparation(cause) => Some(cause),
            Self::Calculation(cause) => Some(cause),
        }
    }
}

async fn run_calculator_turn(
    work: &PostgresCalculatorWork,
    preparation: &PostgresCalculatorPreparation,
) -> Result<(), CalculatorTurnError> {
    work.seed().await.map_err(CalculatorTurnError::Queue)?;
    if let Some(lease) = work.claim().await.map_err(CalculatorTurnError::Queue)? {
        let prepared = preparation
            .prepare(&lease.request)
            .await
            .map_err(CalculatorTurnError::Preparation)?;
        let record = calculate_prepared(prepared).map_err(CalculatorTurnError::Calculation)?;
        work.complete(&lease, &record)
            .await
            .map_err(CalculatorTurnError::Queue)?;
    }
    Ok(())
}

async fn run_consumers<CalculatorTurn, AlertTurn>(
    shutdown: impl Future<Output = ()>,
    calculator_turn: impl FnMut() -> CalculatorTurn,
    alert_turn: impl FnMut() -> AlertTurn,
) where
    CalculatorTurn: Future<Output = Result<(), CalculatorTurnError>>,
    AlertTurn: Future<Output = Result<bool, AlertProcessingError>>,
{
    // Poll shutdown first so a ready signal wins over ready consumer work.
    // Leaving the select drops both consumer futures before the pool closes.
    tokio::select! {
        biased;
        () = shutdown => {}
        () = run_consumer(calculator_turn, "calculator turn failed; durable retry retained") => {}
        () = run_consumer(alert_turn, "alert lifecycle turn failed; durable retry retained") => {}
    }
}

async fn run_consumer<T, E, Turn>(mut turn: impl FnMut() -> Turn, failure_message: &str)
where
    Turn: Future<Output = Result<T, E>>,
{
    loop {
        if !matches!(timeout(TURN_DEADLINE, turn()).await, Ok(Ok(_))) {
            eprintln!("{failure_message}");
        }
        sleep(TURN_PAUSE).await;
    }
}

/// Redacted analytics worker startup failure.
pub enum AnalyticsWorkerError {
    /// The retired schedule-file environment option is present.
    ScheduleFileRetired,
    /// The database URL is missing or cannot be read as Unicode.
    DatabaseConfiguration,
    /// The pool could not connect or configure the database session.
    DatabaseUnavailable,
    /// The database does not match the binary's embedded migrations.
    SchemaIncompatible,
}

impl fmt::Display for AnalyticsWorkerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ScheduleFileRetired => "schedule files retired; use calculator configuration API",
            Self::DatabaseConfiguration => "database configuration required",
            Self::DatabaseUnavailable => "calculator database unavailable",
            Self::SchemaIncompatible => "calculator schema incompatible",
        })
    }
}

impl fmt::Debug for AnalyticsWorkerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl Error for AnalyticsWorkerError {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        future::pending,
    };
    use tokio::time::Instant;

    #[test]
    fn public_worker_startup_errors_expose_only_bounded_messages() {
        for (error, message) in [
            (
                AnalyticsWorkerError::ScheduleFileRetired,
                "schedule files retired; use calculator configuration API",
            ),
            (
                AnalyticsWorkerError::DatabaseConfiguration,
                "database configuration required",
            ),
            (
                AnalyticsWorkerError::DatabaseUnavailable,
                "calculator database unavailable",
            ),
            (
                AnalyticsWorkerError::SchemaIncompatible,
                "calculator schema incompatible",
            ),
        ] {
            assert_eq!(error.to_string(), message);
            assert_eq!(format!("{error:?}"), message);
            assert!(error.source().is_none(), "{message}");
        }
    }

    #[test]
    fn public_worker_future_and_error_can_cross_threads() {
        fn assert_spawnable<E: Error + Send + Sync>(_: impl Future<Output = Result<(), E>> + Send) {
        }

        assert_spawnable(crate::run_analytics_worker());
    }

    #[tokio::test(start_paused = true)]
    async fn alert_consumer_advances_during_a_pending_calculator_turn() {
        let calculator_starts = Cell::new(0);
        let alert_completions = Cell::new(0);
        run_consumers(
            tokio::time::sleep(Duration::from_secs(1)),
            || async {
                calculator_starts.set(calculator_starts.get() + 1);
                pending().await
            },
            || async {
                alert_completions.set(alert_completions.get() + 1);
                Ok(true)
            },
        )
        .await;
        assert_eq!(calculator_starts.get(), 1);
        assert!(
            alert_completions.get() >= 3,
            "only {} alert turns completed within a second",
            alert_completions.get()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn consumers_retry_after_their_deadlines_and_cancel_in_flight_on_shutdown() {
        let start = Instant::now();
        let calculator = PendingConsumer::default();
        let alerts = PendingConsumer::default();

        run_consumers(
            sleep(Duration::from_millis(15_500)),
            || calculator.turn(start),
            || alerts.turn(start),
        )
        .await;

        for consumer in [calculator, alerts] {
            assert_eq!(
                consumer.starts.into_inner(),
                [Duration::ZERO, Duration::from_millis(15_250)]
            );
            assert!(!consumer.in_flight.get());
        }
    }

    #[derive(Default)]
    struct PendingConsumer {
        starts: RefCell<Vec<Duration>>,
        in_flight: Cell<bool>,
    }

    impl PendingConsumer {
        async fn turn<T>(&self, start: Instant) -> T {
            assert!(!self.in_flight.replace(true));
            let _guard = InFlight(&self.in_flight);
            self.starts.borrow_mut().push(start.elapsed());
            pending().await
        }
    }

    struct InFlight<'a>(&'a Cell<bool>);

    impl Drop for InFlight<'_> {
        fn drop(&mut self) {
            self.0.set(false);
        }
    }
}
