use std::error::Error;

use fleetiq_domain::{AssetId, TenantId, UnixTimeMillis};
use fleetiq_ingestion::{AcceptedMessageAppendOutcome, AcceptedMessageLog, PendingAcceptedMessage};
use fleetiq_postgres::{MIGRATOR, PostgresAcceptedMessageLog};
use fleetiq_telemetry::{
    AcceptedMessageId, AcceptedPayload, ProtocolPackageId, ProtocolPackageRef,
    ProtocolPackageVersion,
};
use sqlx::PgPool;
use tokio::time::timeout;

use super::{PROCESS_DEADLINE, assert_checked_server_ready, database_process};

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
    let fingerprint: String = sqlx::query_scalar(indoc::indoc! { r"
        SELECT encode(sha256 (convert_to(string_agg(version::text || ':' || encode(checksum, 'hex') || chr(10), '' ORDER BY version), 'UTF8')), 'hex')
        FROM public._sqlx_migrations
        " })
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        fingerprint, RELEASED_LEDGER_SHA256,
        "baseline SQL and ledger must match the published migration inventory"
    );

    sqlx::raw_sql(include_str!("released_data.sql"))
        .execute(&pool)
        .await?;

    let rejected = timeout(
        PROCESS_DEADLINE,
        database_process(&pool)
            .args(["serve", "--check-schema"])
            .env("FLEETIQ_BIND_ADDRESS", "127.0.0.1:0")
            .output(),
    )
    .await??;
    assert_eq!(rejected.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&rejected.stderr)
            .contains("database schema is not ready: required migration 59 is missing"),
        "checked startup must fail on the released ledger"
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
    assert_checked_server_ready(&pool).await
}

async fn read_ledger(pool: &PgPool) -> sqlx::Result<Vec<(i64, String, bool)>> {
    sqlx::query_as(
        "SELECT version, encode(checksum, 'hex'), success FROM public._sqlx_migrations ORDER BY version",
    )
    .fetch_all(pool)
    .await
}

async fn assert_retained_history(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    let history: Vec<(String, String, i64, i64, i64)> = sqlx::query_as(indoc::indoc! { r"
        SELECT change.tenant_id,
            change.binding_id,
            change.event_at_ms,
            change.resolution_known_at_ms,
            observation.value_integer
        FROM history.asset_property_changes AS change
            JOIN ingestion.decoded_observations AS observation USING (tenant_id, message_id, protocol_package_id, protocol_package_version, output_index)
        " })
    .fetch_all(pool)
    .await?;
    assert_eq!(
        history,
        [("tenant-a".to_owned(), "voltage".to_owned(), 2_000, 150, 42)]
    );

    let mutation = sqlx::query(
        "UPDATE history.asset_property_changes SET event_at_ms = 9_000 WHERE tenant_id = 'tenant-a'",
    )
    .execute(pool)
    .await;
    assert!(
        matches!(mutation, Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("55000")),
        "ordinary updates must leave retained semantic history immutable"
    );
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
