//! Integration tests for authorized, audited tenant grant administration.

#![cfg(test)]

use std::error::Error;

use fleetiq_access::{ManageAccess, TenantAction, TenantAuthorizationService};
use fleetiq_domain::{ActorId, TenantAccessChangeId, TenantId, UnixTimeMillis};
use fleetiq_identity::{
    TenantAccessAdministration, TenantAccessAdministrationError, TenantAccessChangeEffect,
    TenantAccessChangeKind, TenantAccessChangeOutcome, TenantAccessChangeRequest,
};
use fleetiq_postgres::{
    PostgresTenantAccessAdministration, PostgresTenantAccessAdministrationError,
    PostgresTenantAccessPolicy,
};
use sqlx::PgPool;

mod support;

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn grant_revoke_and_exact_retry_are_atomic_and_audited(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed(&pool).await?;
    let administration =
        TenantAccessAdministration::new(PostgresTenantAccessAdministration::new(pool.clone()));

    let grant = request(
        "change-grant",
        "actor-target",
        TenantAction::ReadMetadata,
        TenantAccessChangeKind::Grant,
        100,
    );
    assert_eq!(
        administration
            .apply(manage_access(&pool).await?, grant.clone())
            .await?,
        TenantAccessChangeOutcome::Recorded(TenantAccessChangeEffect::StateChanged)
    );
    assert_eq!(
        administration
            .apply(manage_access(&pool).await?, grant)
            .await?,
        TenantAccessChangeOutcome::AlreadyRecorded(TenantAccessChangeEffect::StateChanged)
    );

    assert_eq!(
        administration
            .apply(
                manage_access(&pool).await?,
                request(
                    "change-grant-again",
                    "actor-target",
                    TenantAction::ReadMetadata,
                    TenantAccessChangeKind::Grant,
                    101,
                ),
            )
            .await?,
        TenantAccessChangeOutcome::Recorded(TenantAccessChangeEffect::NoStateChange)
    );

    assert_eq!(
        administration
            .apply(
                manage_access(&pool).await?,
                request(
                    "change-revoke",
                    "actor-target",
                    TenantAction::ReadMetadata,
                    TenantAccessChangeKind::Revoke,
                    102,
                ),
            )
            .await?,
        TenantAccessChangeOutcome::Recorded(TenantAccessChangeEffect::StateChanged)
    );

    let grant_count: i64 = sqlx::query_scalar!(
        r#"
        SELECT count(*) AS "count!"
        FROM identity.tenant_action_grants
        WHERE tenant_id = 'tenant-a'
            AND actor_id = 'actor-target'
            AND action = 'metadata.read'
        "#
    )
    .fetch_one(&pool)
    .await?;
    let audit_count: i64 =
        sqlx::query_scalar!("SELECT count(*) AS \"count!\" FROM identity.tenant_access_changes")
            .fetch_one(&pool)
            .await?;
    assert_eq!(grant_count, 0);
    assert_eq!(audit_count, 3);
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn reused_change_identity_with_different_content_is_a_collision(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed(&pool).await?;
    seed_actor(&pool, "actor-other").await?;
    let administration =
        TenantAccessAdministration::new(PostgresTenantAccessAdministration::new(pool.clone()));

    administration
        .apply(
            manage_access(&pool).await?,
            request(
                "change-a",
                "actor-target",
                TenantAction::ReadMetadata,
                TenantAccessChangeKind::Grant,
                100,
            ),
        )
        .await?;

    let error = administration
        .apply(
            manage_access(&pool).await?,
            request(
                "change-a",
                "actor-other",
                TenantAction::ReadMetadata,
                TenantAccessChangeKind::Grant,
                100,
            ),
        )
        .await
        .expect_err("one command identity must not name different content");

    assert!(matches!(
        error,
        TenantAccessAdministrationError::Repository(
            PostgresTenantAccessAdministrationError::IdentityCollision {
                ref tenant_id,
                ref change_id,
            }
        ) if tenant_id.as_str() == "tenant-a" && change_id.as_str() == "change-a"
    ));
    assert_eq!(audit_count(&pool).await?, 1);
    Ok(())
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn failed_mutation_leaves_no_audit_and_audit_rows_are_immutable(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed(&pool).await?;
    let administration =
        TenantAccessAdministration::new(PostgresTenantAccessAdministration::new(pool.clone()));

    let error = administration
        .apply(
            manage_access(&pool).await?,
            request(
                "missing-target",
                "actor-missing",
                TenantAction::ReadMetadata,
                TenantAccessChangeKind::Grant,
                100,
            ),
        )
        .await
        .expect_err("missing target actor must fail atomically");
    assert!(matches!(
        error,
        TenantAccessAdministrationError::Repository(
            PostgresTenantAccessAdministrationError::Repository(_)
        )
    ));
    assert_eq!(audit_count(&pool).await?, 0);

    administration
        .apply(
            manage_access(&pool).await?,
            request(
                "immutable-change",
                "actor-target",
                TenantAction::ReadMetadata,
                TenantAccessChangeKind::Grant,
                101,
            ),
        )
        .await?;
    for statement in [
        "UPDATE identity.tenant_access_changes SET state_changed = FALSE",
        "DELETE FROM identity.tenant_access_changes",
    ] {
        let error = sqlx::query(statement)
            .execute(&pool)
            .await
            .expect_err("audit evidence must be immutable");
        assert!(error.as_database_error().is_some());
    }
    Ok(())
}

async fn seed(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::query!("INSERT INTO metadata.tenants ( tenant_id) VALUES ( 'tenant-a')")
        .execute(pool)
        .await?;
    seed_actor(pool, "actor-admin").await?;
    seed_actor(pool, "actor-target").await?;
    seed_grant(pool, "actor-admin", "access.manage").await
}

async fn seed_actor(pool: &PgPool, actor_id: &str) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO identity.actors ( actor_id) VALUES ( $1)",
        actor_id
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_grant(pool: &PgPool, actor_id: &str, action: &str) -> sqlx::Result<()> {
    sqlx::query!(
        r"
        INSERT INTO identity.tenant_action_grants (
            tenant_id,
            actor_id,
            action)
        VALUES (
            'tenant-a',
            $1,
            $2)
        ",
        actor_id,
        action
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn manage_access(
    pool: &PgPool,
) -> Result<fleetiq_access::AuthorizedTenant<ManageAccess>, Box<dyn Error>> {
    Ok(
        TenantAuthorizationService::new(PostgresTenantAccessPolicy::new(pool.clone()))
            .authorize::<ManageAccess>(
                support::authenticated_actor("actor-admin").await,
                TenantId::new("tenant-a")?,
            )
            .await?,
    )
}

fn request(
    change_id: &str,
    target_actor_id: &str,
    action: TenantAction,
    kind: TenantAccessChangeKind,
    recorded_at_ms: i64,
) -> TenantAccessChangeRequest {
    TenantAccessChangeRequest::new(
        TenantAccessChangeId::new(change_id).expect("test change ID is valid"),
        ActorId::new(target_actor_id).expect("test target actor ID is valid"),
        action,
        kind,
        UnixTimeMillis::new(recorded_at_ms),
    )
}

async fn audit_count(pool: &PgPool) -> sqlx::Result<i64> {
    sqlx::query_scalar!("SELECT count(*) AS \"count!\" FROM identity.tenant_access_changes")
        .fetch_one(pool)
        .await
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn delivery_retries_keep_original_time_and_effect_but_exact_commands_compare_time(
    pool: PgPool,
) -> Result<(), Box<dyn Error>> {
    seed(&pool).await?;
    let service =
        TenantAccessAdministration::new(PostgresTenantAccessAdministration::new(pool.clone()));
    for (time, expected) in [
        (
            100,
            TenantAccessChangeOutcome::Recorded(TenantAccessChangeEffect::StateChanged),
        ),
        (
            999,
            TenantAccessChangeOutcome::AlreadyRecorded(TenantAccessChangeEffect::StateChanged),
        ),
    ] {
        let delivery = TenantAccessChangeRequest::for_delivery(
            TenantAccessChangeId::new("delivery")?,
            ActorId::new("actor-target")?,
            TenantAction::ReadMetadata,
            TenantAccessChangeKind::Grant,
            UnixTimeMillis::new(time),
        );
        assert_eq!(
            service.apply(manage_access(&pool).await?, delivery).await?,
            expected
        );
    }
    let strict = request(
        "delivery",
        "actor-target",
        TenantAction::ReadMetadata,
        TenantAccessChangeKind::Grant,
        999,
    );
    assert!(matches!(
        service.apply(manage_access(&pool).await?, strict).await,
        Err(TenantAccessAdministrationError::Repository(
            PostgresTenantAccessAdministrationError::IdentityCollision { .. }
        ))
    ));
    service
        .apply(
            manage_access(&pool).await?,
            request(
                "remove",
                "actor-target",
                TenantAction::ReadMetadata,
                TenantAccessChangeKind::Revoke,
                1000,
            ),
        )
        .await?;
    let retry = TenantAccessChangeRequest::for_delivery(
        TenantAccessChangeId::new("delivery")?,
        ActorId::new("actor-target")?,
        TenantAction::ReadMetadata,
        TenantAccessChangeKind::Grant,
        UnixTimeMillis::new(2000),
    );
    assert_eq!(
        service.apply(manage_access(&pool).await?, retry).await?,
        TenantAccessChangeOutcome::AlreadyRecorded(TenantAccessChangeEffect::StateChanged)
    );
    assert_eq!(
        sqlx::query_scalar!(
            r"
            SELECT recorded_at_ms
            FROM identity.tenant_access_changes
            WHERE tenant_id = 'tenant-a'
                AND change_id = 'delivery'
            "
        )
        .fetch_one(&pool)
        .await?,
        100
    );
    assert_eq!(audit_count(&pool).await?, 2);
    assert_eq!(
        sqlx::query_scalar!("SELECT count(*) AS \"count!\" FROM identity.tenant_action_grants WHERE actor_id = 'actor-target'")
        .fetch_one(&pool)
        .await?,
        0
    );
    Ok(())
}
