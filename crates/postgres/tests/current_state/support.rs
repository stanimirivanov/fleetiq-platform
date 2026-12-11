use fleetiq_domain::{
    AssetId, DefinitionVersion, PropertyDefinitionId, PropertyDefinitionRef, SignalTarget,
};
use fleetiq_postgres::PostgresCurrentStateRepository;
use fleetiq_projection::{ProjectionMaintenance, ProjectionTick};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::{error::Error, time::Duration};
pub(super) const INSERT: &str = indoc::indoc! { r"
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
        'message-1',
        'vendor.protocol',
        '1',
        $1,
        'binding-1',
        1,
        $2,
        $3,
        1000,
        150)
    ON CONFLICT
        DO NOTHING
    " };
pub(super) async fn setup(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(include_str!("../property_history/topology.sql"))
        .execute(pool)
        .await?;
    Ok(())
}
pub(super) async fn append(
    pool: &PgPool,
    output: i64,
    basis: &str,
    event: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(INSERT)
        .bind(output)
        .bind(basis)
        .bind(event)
        .execute(pool)
        .await?;
    Ok(())
}
pub(super) fn target(property: &str, version: u32) -> Result<SignalTarget, Box<dyn Error>> {
    Ok(SignalTarget::new(
        AssetId::new("asset-a")?,
        PropertyDefinitionRef::new(
            PropertyDefinitionId::new(property)?,
            DefinitionVersion::new(version)?,
        ),
    ))
}
pub(super) async fn drain(
    repository: &PostgresCurrentStateRepository,
) -> Result<(), Box<dyn Error>> {
    for _ in 0..5 {
        if repository.tick().await? == ProjectionTick::Idle {
            return Ok(());
        }
    }
    Err("projection did not drain within fixture bound".into())
}

// Open a separate pool so observation cannot reuse the maintenance session.
pub(super) async fn fresh_repository(
    using: &PgPool,
) -> Result<PostgresCurrentStateRepository, sqlx::Error> {
    Ok(PostgresCurrentStateRepository::new(
        fresh_pool(using).await?,
    ))
}

pub(super) async fn fresh_pool(using: &PgPool) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*using.connect_options()).clone())
        .await
}

// The deferred trigger can wait for this fixture lock only after COMMIT arrives.
pub(super) async fn wait_for_rebuild_commit(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar(indoc::indoc! { r"
                SELECT EXISTS (
                        SELECT 1
                        FROM pg_locks
                        WHERE locktype = 'advisory'
                            AND classid = 0
                            AND objid = 74676
                            AND objsubid = 1
                            AND NOT granted
                            AND DATABASE = (
                                SELECT oid
                                FROM pg_database
                                WHERE datname = current_database()))
                " })
            .fetch_one(pool)
            .await?;
            if waiting {
                return Ok::<(), sqlx::Error>(());
            }
        }
    })
    .await??;
    Ok(())
}
