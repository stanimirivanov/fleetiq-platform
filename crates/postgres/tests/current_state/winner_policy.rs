use std::{cmp::Ordering, error::Error};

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

#[derive(Clone, Copy)]
struct Candidate {
    message_suffix: &'static str,
    package: &'static str,
    version: &'static str,
    output: u32,
    binding: &'static str,
    revision: u64,
    basis: EventTimeBasis,
    event_lag: i64,
}

const BASE: Candidate = Candidate {
    message_suffix: "10",
    package: "vendor.package-10",
    version: "10",
    output: 9,
    binding: "binding-10",
    revision: 9,
    basis: EventTimeBasis::DeviceRecorded,
    event_lag: 0,
};

// Each pair is declared in (loser, winner) order. Decimal-looking strings
// distinguish lexical from numeric order, with the opposite result for numbers.
const CASES: [(&str, Candidate, Candidate); 8] = [
    (
        "event time before message ID",
        Candidate {
            message_suffix: "9",
            event_lag: 1,
            ..BASE
        },
        BASE,
    ),
    (
        "lexical message ID",
        BASE,
        Candidate {
            message_suffix: "9",
            ..BASE
        },
    ),
    // A persisted message fixes its decoder package and version. Package fields
    // can disagree across candidates only when their message IDs also differ.
    (
        "message ID before package ID",
        Candidate {
            package: "vendor.package-9",
            ..BASE
        },
        Candidate {
            message_suffix: "9",
            ..BASE
        },
    ),
    (
        "message ID before package version",
        Candidate {
            version: "9",
            ..BASE
        },
        Candidate {
            message_suffix: "9",
            ..BASE
        },
    ),
    (
        "numeric output index",
        BASE,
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
        "numeric binding revision",
        BASE,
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
    for (round, (label, loser, winner)) in CASES.into_iter().enumerate() {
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
    for (round, (label, loser, winner)) in CASES.into_iter().enumerate() {
        let first = fixture.append(2 * round, loser).await?;
        fixture.tick_applied(label, 1).await?;
        fixture.assert_current_identity(label, first.id()).await?;

        let second = fixture.append(2 * round, winner).await?;
        fixture.tick_applied(label, 1).await?;
        fixture.assert_winner(label, &second, &first).await?;

        let first = fixture.append(2 * round + 1, winner).await?;
        fixture.tick_applied(label, 1).await?;
        fixture.assert_current_identity(label, first.id()).await?;

        let second = fixture.append(2 * round + 1, loser).await?;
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
    for (round, (label, loser, winner)) in CASES.into_iter().enumerate() {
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

    async fn append(
        &self,
        round: usize,
        candidate: Candidate,
    ) -> Result<StoredPropertyChange, Box<dyn Error>> {
        let message =
            AcceptedMessageId::new(format!("winner-{round}-{}", candidate.message_suffix))?;
        let package = ProtocolPackageRef::new(
            ProtocolPackageId::new(candidate.package)?,
            ProtocolPackageVersion::new(candidate.version)?,
        );
        let id = AssetPropertyChangeId::from_parts(
            DecodedObservationId::new(message, package, candidate.output),
            SignalBindingId::new(candidate.binding)?,
            RecordRevision::new(candidate.revision)?,
            candidate.basis,
        );

        // A new trial has a later event time than the previous trial, so its
        // candidates compete only with each other for the exact target.
        let received_at = 10_000 + 10 * i64::try_from(round)?;
        let event_at = received_at - candidate.event_lag;
        let source = id.observation_id();
        sqlx::query(include_str!("winner_source.sql"))
            .bind(source.message_id().as_str())
            .bind(source.decoded_by().id().as_str())
            .bind(source.decoded_by().version().as_str())
            .bind(received_at)
            .bind(event_at)
            .execute(&self.pool)
            .await?;

        let basis = match candidate.basis {
            EventTimeBasis::DeviceRecorded => "device_recorded",
            EventTimeBasis::ReceivedAt => "received_at",
        };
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
