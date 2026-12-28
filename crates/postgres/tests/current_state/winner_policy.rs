use std::{cmp::Ordering, error::Error, num::TryFromIntError};

use bigdecimal::BigDecimal;
use fleetiq_domain::{RecordRevision, SignalBindingId, SignalTarget, TenantId};
use fleetiq_history::{AssetPropertyChangeView, StoredPropertyChange};
use fleetiq_postgres::{PostgresAssetPropertyChangeView, PostgresCurrentStateRepository};
use fleetiq_projection::{
    AppliedBatchCount, CurrentStateRepository, ProjectionMaintenance, ProjectionTick,
    compare_precedence,
};
use fleetiq_semantics::{AssetPropertyChangeId, EventTimeBasis};
use fleetiq_telemetry::{
    AcceptedMessageId, DecodedObservationId, ProtocolPackageId, ProtocolPackageRef,
    ProtocolPackageVersion,
};
use sqlx::PgPool;

use super::support::{drain, setup, target};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Message {
    suffix: &'static str,
    package: &'static str,
    version: &'static str,
    device_lag: i64,
}

impl Message {
    fn id(self, round: usize) -> String {
        format!("winner-{round}-{}", self.suffix)
    }
}

const MESSAGE: Message = Message {
    suffix: "10",
    package: "vendor.package-10",
    version: "10",
    device_lag: 0,
};

const LATER_MESSAGE_ID: Message = Message {
    suffix: "9",
    ..MESSAGE
};

#[derive(Clone, Copy)]
struct Candidate {
    message: Message,
    output: u32,
    binding: &'static str,
    revision: u64,
    basis: EventTimeBasis,
}

const BASE: Candidate = Candidate {
    message: MESSAGE,
    output: 9,
    binding: "binding-10",
    revision: 9,
    basis: EventTimeBasis::DeviceRecorded,
};

// Each pair is declared in (loser, winner) order. Decimal-looking strings
// distinguish lexical from numeric order, with the opposite result for numbers.
const CASES: &[(&str, Candidate, Candidate)] = &[
    (
        "event time before message ID",
        Candidate {
            message: Message {
                device_lag: 1,
                ..LATER_MESSAGE_ID
            },
            ..BASE
        },
        BASE,
    ),
    (
        "lexical message ID",
        BASE,
        Candidate {
            message: LATER_MESSAGE_ID,
            ..BASE
        },
    ),
    // A persisted message fixes its decoder package and version. Package fields
    // can disagree across candidates only when their message IDs also differ.
    (
        "message ID before package ID",
        Candidate {
            message: Message {
                package: "vendor.package-9",
                ..MESSAGE
            },
            ..BASE
        },
        Candidate {
            message: LATER_MESSAGE_ID,
            ..BASE
        },
    ),
    (
        "message ID before package version",
        Candidate {
            message: Message {
                version: "9",
                ..MESSAGE
            },
            ..BASE
        },
        Candidate {
            message: LATER_MESSAGE_ID,
            ..BASE
        },
    ),
    (
        "message ID before output index",
        Candidate { output: 10, ..BASE },
        Candidate {
            message: LATER_MESSAGE_ID,
            ..BASE
        },
    ),
    (
        "numeric output index",
        BASE,
        Candidate { output: 10, ..BASE },
    ),
    (
        "output index before binding ID",
        Candidate {
            binding: "binding-9",
            ..BASE
        },
        Candidate { output: 10, ..BASE },
    ),
    (
        "lexical binding ID",
        BASE,
        Candidate {
            binding: "binding-9",
            ..BASE
        },
    ),
    (
        "binding ID before revision",
        Candidate {
            revision: 10,
            ..BASE
        },
        Candidate {
            binding: "binding-9",
            ..BASE
        },
    ),
    (
        "numeric binding revision",
        BASE,
        Candidate {
            revision: 10,
            ..BASE
        },
    ),
    (
        "revision before event-time basis",
        Candidate {
            basis: EventTimeBasis::ReceivedAt,
            ..BASE
        },
        Candidate {
            revision: 10,
            ..BASE
        },
    ),
    (
        "event-time basis",
        BASE,
        Candidate {
            basis: EventTimeBasis::ReceivedAt,
            ..BASE
        },
    ),
];

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn winner_policy_selects_among_candidates_in_one_tick(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    let fixture = WinnerFixture::new(pool).await?;
    for (round, &(label, loser, winner)) in CASES.iter().enumerate() {
        fixture
            .seed_messages(round, loser.message, winner.message)
            .await?;
        let loser = fixture.append(round, loser).await?;
        let winner = fixture.append(round, winner).await?;
        fixture.tick_applied(label, 2).await?;
        fixture.assert_winner(label, &winner, &loser).await?;
    }
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn winner_policy_replaces_or_retains_the_incumbent_across_ticks(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    let fixture = WinnerFixture::new(pool).await?;
    for (case, &(label, loser, winner)) in CASES.iter().enumerate() {
        let round = 2 * case;
        fixture
            .seed_messages(round, loser.message, winner.message)
            .await?;
        let first = fixture.append(round, loser).await?;
        fixture.tick_applied(label, 1).await?;
        fixture.assert_current_identity(label, first.id()).await?;

        let second = fixture.append(round, winner).await?;
        fixture.tick_applied(label, 1).await?;
        fixture.assert_winner(label, &second, &first).await?;

        let round = round + 1;
        fixture
            .seed_messages(round, loser.message, winner.message)
            .await?;
        let first = fixture.append(round, winner).await?;
        fixture.tick_applied(label, 1).await?;
        fixture.assert_current_identity(label, first.id()).await?;

        let second = fixture.append(round, loser).await?;
        fixture.tick_applied(label, 1).await?;
        fixture.assert_winner(label, &first, &second).await?;
    }
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn winner_policy_rebuilds_from_history_with_unprocessed_candidates(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    let fixture = WinnerFixture::new(pool).await?;
    for (round, &(label, loser, winner)) in CASES.iter().enumerate() {
        fixture
            .seed_messages(round, loser.message, winner.message)
            .await?;
        let loser = fixture.append(round, loser).await?;
        let winner = fixture.append(round, winner).await?;
        fixture.repository.rebuild(&fixture.tenant).await?;
        fixture.assert_winner(label, &winner, &loser).await?;
        assert_eq!(fixture.repository.tick().await?, ProjectionTick::Idle);
    }
    Ok(())
}

struct WinnerFixture {
    pool: PgPool,
    repository: PostgresCurrentStateRepository,
    history: PostgresAssetPropertyChangeView,
    tenant: TenantId,
    target: SignalTarget,
}

impl WinnerFixture {
    async fn new(pool: PgPool) -> Result<Self, Box<dyn Error>> {
        setup(&pool).await?;
        sqlx::raw_sql(include_str!("winner_bindings.sql"))
            .execute(&pool)
            .await?;
        let repository = PostgresCurrentStateRepository::new(pool.clone());
        drain(&repository).await?;
        Ok(Self {
            history: PostgresAssetPropertyChangeView::new(pool.clone()),
            pool,
            repository,
            tenant: TenantId::new("tenant-a")?,
            target: target("electrical.voltage", 1)?,
        })
    }

    async fn seed_messages(
        &self,
        round: usize,
        first: Message,
        second: Message,
    ) -> Result<(), Box<dyn Error>> {
        self.seed_message(round, first).await?;
        // A shared message has identical immutable source facts. A duplicate
        // ID with different facts falls through and fails the insert.
        if second != first {
            self.seed_message(round, second).await?;
        }
        Ok(())
    }

    async fn seed_message(&self, round: usize, message: Message) -> Result<(), Box<dyn Error>> {
        let received_at = received_at(round)?;
        sqlx::query(include_str!("winner_source.sql"))
            .bind(message.id(round))
            .bind(message.package)
            .bind(message.version)
            .bind(received_at)
            .bind(received_at - message.device_lag)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn append(
        &self,
        round: usize,
        candidate: Candidate,
    ) -> Result<StoredPropertyChange, Box<dyn Error>> {
        let message = AcceptedMessageId::new(candidate.message.id(round))?;
        let package = ProtocolPackageRef::new(
            ProtocolPackageId::new(candidate.message.package)?,
            ProtocolPackageVersion::new(candidate.message.version)?,
        );
        let id = AssetPropertyChangeId::from_parts(
            DecodedObservationId::new(message, package, candidate.output),
            SignalBindingId::new(candidate.binding)?,
            RecordRevision::new(candidate.revision)?,
            candidate.basis,
        );

        let received_at = received_at(round)?;
        let (basis, event_at) = match candidate.basis {
            EventTimeBasis::DeviceRecorded => (
                "device_recorded",
                received_at - candidate.message.device_lag,
            ),
            EventTimeBasis::ReceivedAt => ("received_at", received_at),
            EventTimeBasis::Estimated | EventTimeBasis::Anchored => {
                return Err("ordinary projection fixture has no boot clock resolution".into());
            }
        };

        // This fixture isolates projection ordering. The resolver would mark
        // the overlapping bindings ambiguous; the history insert trigger
        // still checks each candidate's source and binding lineage.
        let source = id.observation_id();
        sqlx::query(indoc::indoc! { r"
            INSERT INTO history.asset_property_changes (
                tenant_id,
                message_id,
                protocol_package_id,
                protocol_package_version,
                output_index,
                binding_id,
                binding_revision,
                event_time_basis,
                event_at_ms,
                resolution_effective_at_ms,
                resolution_known_at_ms)
            VALUES (
                'tenant-a',
                $1,
                $2,
                $3,
                $4,
                $5,
                $6,
                $7,
                $8,
                $8,
                $9)
            " })
        .bind(source.message_id().as_str())
        .bind(source.decoded_by().id().as_str())
        .bind(source.decoded_by().version().as_str())
        .bind(i64::from(source.output_index()))
        .bind(id.binding_id().as_str())
        .bind(BigDecimal::from(id.binding_revision().get()))
        .bind(basis)
        .bind(event_at)
        .bind(100 * i64::try_from(candidate.revision)?)
        .execute(&self.pool)
        .await?;

        self.history
            .find(&self.tenant, &id)
            .await?
            .ok_or_else(|| format!("missing fixture history for {id:?}").into())
    }

    async fn tick_applied(&self, label: &str, count: u16) -> Result<(), Box<dyn Error>> {
        assert_eq!(
            self.repository.tick().await?,
            ProjectionTick::Applied(AppliedBatchCount::new(count)?),
            "{label}",
        );
        Ok(())
    }

    async fn assert_winner(
        &self,
        label: &str,
        expected: &StoredPropertyChange,
        other: &StoredPropertyChange,
    ) -> Result<(), Box<dyn Error>> {
        assert_eq!(
            compare_precedence(expected, other),
            Ordering::Greater,
            "Rust: {label}"
        );
        self.assert_current_identity(label, expected.id()).await
    }

    async fn assert_current_identity(
        &self,
        label: &str,
        expected: &AssetPropertyChangeId,
    ) -> Result<(), Box<dyn Error>> {
        let snapshot = self
            .repository
            .snapshot(&self.tenant, &self.target)
            .await?
            .ok_or_else(|| format!("missing fixture target for {label}"))?;
        let [persisted] = snapshot.state().items() else {
            return Err(format!("expected exactly one persisted winner for {label}").into());
        };
        assert_eq!(persisted.id(), expected, "PostgreSQL: {label}");
        Ok(())
    }
}

// Successive rounds have later event times, so their candidates can compete for
// the same property without an earlier round's winner affecting the result.
fn received_at(round: usize) -> Result<i64, TryFromIntError> {
    Ok(10_000 + 10 * i64::try_from(round)?)
}
