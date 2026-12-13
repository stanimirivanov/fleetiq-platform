use std::{error::Error, fmt::Write};

use fleetiq_domain::{AssetId, TenantId, UnixTimeMillis};
use fleetiq_ingestion::{AcceptedMessageAppendOutcome, AcceptedMessageLog, PendingAcceptedMessage};
use fleetiq_postgres::{MIGRATOR, PostgresAcceptedMessageLog};
use fleetiq_telemetry::{
    AcceptedMessageId, AcceptedPayload, ProtocolPackageId, ProtocolPackageRef,
    ProtocolPackageVersion,
};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, types::BigDecimal};
use tokio::time::timeout;

use super::{
    PROCESS_DEADLINE, assert_checked_startup_accepts_schema, checked_startup_failure,
    database_process,
};

const RELEASED_MIGRATION: i64 = 58;
const RELEASED_MIGRATION_COUNT: usize = 58;
// Version and SQLx checksum pairs from the protected 58-entry publication.
const RELEASED_LEDGER_SHA256: &str =
    "4f268166cabd2ddfc43e941abbb4394851f2f990251343e35c5e00258ea5d4a7";

#[sqlx::test(migrations = false)]
async fn checked_startup_and_retained_data_survive_the_released_schema_upgrade(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    MIGRATOR.run_to(RELEASED_MIGRATION, &pool).await?;
    let released = read_ledger(&pool).await?;
    assert_eq!(released.len(), RELEASED_MIGRATION_COUNT);
    assert!(released.iter().all(|(_, _, success)| *success));
    let mut digest = Sha256::new();
    for (version, checksum, _) in &released {
        digest.update(format!("{version}:{checksum}\n"));
    }
    let mut fingerprint = String::new();
    for byte in digest.finalize() {
        write!(fingerprint, "{byte:02x}")?;
    }
    assert_eq!(
        fingerprint, RELEASED_LEDGER_SHA256,
        "baseline SQL and ledger must match the published migration inventory"
    );

    sqlx::raw_sql(include_str!("released_data.sql"))
        .execute(&pool)
        .await?;

    let diagnostic = checked_startup_failure(&pool).await?;
    assert!(
        diagnostic == "database schema is not ready: required migration 59 is missing",
        "checked startup must reject the released ledger before attempting to bind"
    );
    assert_eq!(read_ledger(&pool).await?, released);

    let upgrade = timeout(
        PROCESS_DEADLINE,
        database_process(&pool).arg("migrate").output(),
    )
    .await??;
    assert!(upgrade.status.success(), "candidate migration failed");
    let upgraded = read_ledger(&pool).await?;
    assert!(upgraded.starts_with(&released));
    assert!(upgraded.len() > released.len());
    let retained_tenants: Vec<(String, bool)> = sqlx::query_as(
        "SELECT tenant_id, runtime_lock_guard FROM metadata.tenants ORDER BY tenant_id",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        retained_tenants,
        [("tenant-a".to_owned(), true), ("tenant-b".to_owned(), true)]
    );

    assert_retained_history(&pool).await?;
    assert_retained_receipts(&pool).await?;
    assert_checked_startup_accepts_schema(&pool).await
}

async fn read_ledger(pool: &PgPool) -> sqlx::Result<Vec<(i64, String, bool)>> {
    sqlx::query_as(
        "SELECT version, encode(checksum, 'hex'), success FROM public._sqlx_migrations ORDER BY version",
    )
    .fetch_all(pool)
    .await
}

#[derive(Debug, PartialEq, sqlx::FromRow)]
struct RetainedHistory {
    tenant_id: String,
    binding_id: String,
    binding_revision: BigDecimal,
    event_time_basis: String,
    event_at_ms: i64,
    resolution_effective_at_ms: i64,
    resolution_known_at_ms: i64,
    value_integer: i64,
}

async fn assert_retained_history(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    let history: Vec<RetainedHistory> = sqlx::query_as(indoc::indoc! { r"
        SELECT change.tenant_id,
            change.binding_id,
            change.binding_revision,
            change.event_time_basis,
            change.event_at_ms,
            change.resolution_effective_at_ms,
            change.resolution_known_at_ms,
            observation.value_integer
        FROM history.asset_property_changes AS change
            JOIN ingestion.decoded_observations AS observation USING (tenant_id, message_id, protocol_package_id, protocol_package_version, output_index)
        " })
    .fetch_all(pool)
    .await?;
    assert_eq!(
        history,
        [RetainedHistory {
            tenant_id: "tenant-a".to_owned(),
            binding_id: "voltage".to_owned(),
            binding_revision: BigDecimal::from(1),
            event_time_basis: "received_at".to_owned(),
            event_at_ms: 2_000,
            resolution_effective_at_ms: 1_000,
            resolution_known_at_ms: 150,
            value_integer: 42,
        }]
    );

    for (operation, statement) in [
        (
            "UPDATE",
            "UPDATE history.asset_property_changes SET event_at_ms = 9_000 WHERE tenant_id = 'tenant-a'",
        ),
        (
            "DELETE",
            "DELETE FROM history.asset_property_changes WHERE tenant_id = 'tenant-a'",
        ),
    ] {
        let mutation = sqlx::query(statement).execute(pool).await;
        assert!(
            matches!(mutation, Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("55000")),
            "{operation} must leave retained semantic history immutable"
        );
    }
    Ok(())
}

async fn assert_retained_receipts(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    let log = PostgresAcceptedMessageLog::new(pool.clone());
    for (tenant, device, received_at, payload) in [
        ("tenant-a", "gateway-a", 2_000, &b"frame-a"[..]),
        ("tenant-b", "gateway-b", 3_000, &b"frame-b"[..]),
    ] {
        let exact_retry = PendingAcceptedMessage::new(
            AcceptedMessageId::new("message-1")?,
            TenantId::new(tenant)?,
            AssetId::new(device)?,
            ProtocolPackageRef::new(
                ProtocolPackageId::new("vendor.protocol")?,
                ProtocolPackageVersion::new("1")?,
            ),
            UnixTimeMillis::new(received_at),
            AcceptedPayload::new(payload),
        );
        assert!(
            matches!(
                log.append(&exact_retry).await?,
                AcceptedMessageAppendOutcome::AlreadyPresent(message)
                    if message == exact_retry.into_accepted_message()
            ),
            "each tenant must recover its own first durable receipt"
        );
    }

    let cross_tenant_reference = sqlx::query(indoc::indoc! { r"
        INSERT INTO ingestion.accepted_messages (
            tenant_id,
            message_id,
            device_asset_id,
            protocol_package_id,
            protocol_package_version,
            received_at_ms,
            payload)
        VALUES (
            'tenant-b',
            'cross-tenant',
            'gateway-a',
            'vendor.protocol',
            '1',
            4000,
            'frame')
        " })
    .execute(pool)
    .await;
    assert!(
        matches!(
            cross_tenant_reference,
            Err(sqlx::Error::Database(error))
                if error.constraint() == Some("fk_accepted_messages_device")
        ),
        "retained tenant ownership must reject references to another tenant's device"
    );
    Ok(())
}
