use super::PostgresProtocolRoutingRepository;
use crate::{PostgresProtocolArtifactStore, PostgresProtocolPackageCatalog};
use fleetiq_domain::{TenantId, UnixTimeMillis};
use fleetiq_ingestion::{
    ProtocolArtifact, ProtocolArtifactStore, ProtocolPackageCatalog,
    record_routes::{
        Manager, RecordRelease, RecordRoute, RecordRoutes, Review, RouteError,
        RouteError::{Denied, Unavailable},
    },
    tcp_custody::RoutePin,
};
use fleetiq_protocol_sdk::record_wire::RecordPins;
use fleetiq_telemetry::ProtocolPackageRef;
use sqlx::{Postgres, Transaction};
use std::num::NonZeroU32;

fn revision(value: i64) -> Result<NonZeroU32, RouteError> {
    u32::try_from(value)
        .ok()
        .and_then(NonZeroU32::new)
        .ok_or(Denied)
}

impl PostgresProtocolRoutingRepository {
    // Recheck the actor after compilation and hold authority through commit.
    async fn manager_tx(&self, manager: &Manager) -> Result<Transaction<'_, Postgres>, RouteError> {
        let mut tx = self.pool.begin().await.map_err(|_| Unavailable)?;
        sqlx::query_file!(
            "src/ingestion/protocol_routing/record/manager.sql",
            manager.tenant_id().as_str(),
            manager.actor_id().as_str()
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Unavailable)?
        .ok_or(Denied)?;
        Ok(tx)
    }
}

impl RecordRoutes for PostgresProtocolRoutingRepository {
    async fn artifact(
        &self,
        tenant: &TenantId,
        package: &ProtocolPackageRef,
    ) -> Result<ProtocolArtifact, RouteError> {
        let release = PostgresProtocolPackageCatalog::new(self.pool.clone())
            .find(tenant, package)
            .await
            .map_err(|_| Unavailable)?
            .ok_or(Denied)?;
        PostgresProtocolArtifactStore::new(self.pool.clone())
            .find(&release)
            .await
            .map_err(|_| Unavailable)?
            .filter(|a| a.matches(&release))
            .ok_or(Denied)
    }

    async fn record(
        &self,
        manager: Manager,
        review: &Review,
        time: UnixTimeMillis,
    ) -> Result<(), RouteError> {
        let mut tx = self.manager_tx(&manager).await?;
        let p = review.pins();
        sqlx::query_file!(
            "src/ingestion/protocol_routing/record/admit.sql",
            manager.tenant_id().as_str(),
            p.package_id,
            p.package_version,
            p.digest.as_slice(),
            p.world,
            i32::try_from(p.policy).map_err(|_| Denied)?,
            p.execution.as_slice(),
            manager.actor_id().as_str(),
            time.get()
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| Unavailable)?;
        tx.commit().await.map_err(|_| Unavailable)
    }

    async fn current(&self, manager: Manager, route: &RecordRoute) -> Result<u32, RouteError> {
        let row = sqlx::query_file!(
            "src/ingestion/protocol_routing/record/revision.sql",
            manager.tenant_id().as_str(),
            route.device.as_str(),
            route.channel.as_str()
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| Unavailable)?;
        row.map_or(Ok(0), |r| revision(r.revision).map(NonZeroU32::get))
    }

    async fn change(
        &self,
        manager: Manager,
        route: &RecordRoute,
        expected: u32,
        selection: Option<&RecordRelease>,
        time: UnixTimeMillis,
    ) -> Result<NonZeroU32, RouteError> {
        let tenant = manager.tenant_id().as_str();
        let mut tx = self.manager_tx(&manager).await?;
        let admission = if let Some(release) = selection {
            if release.tenant() != manager.tenant_id() {
                return Err(Denied);
            }
            let p = release.pins();
            let found = sqlx::query_file!(
                "src/ingestion/protocol_routing/record/admission.sql",
                tenant,
                p.package_id,
                p.package_version,
                p.digest.as_slice(),
                p.world,
                i32::try_from(p.policy).map_err(|_| Denied)?,
                p.execution.as_slice()
            )
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| Unavailable)?
            .ok_or(Denied)?;
            Some(found.admission_id)
        } else {
            None
        };
        let device = route.device.as_str();
        let channel = route.channel.as_str();
        if expected == 0 && admission.is_some() {
            sqlx::query_file!(
                "src/ingestion/protocol_routing/record/init.sql",
                tenant,
                device,
                channel
            )
            .execute(&mut *tx)
            .await
            .map_err(|_| Unavailable)?;
        }
        let row = sqlx::query_file!(
            "src/ingestion/protocol_routing/record/change.sql",
            tenant,
            device,
            channel,
            i64::from(expected)
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Unavailable)?
        .ok_or(Denied)?;
        let next = revision(row.revision)?;
        sqlx::query_file!(
            "src/ingestion/protocol_routing/record/append.sql",
            tenant,
            device,
            channel,
            row.revision,
            admission,
            manager.actor_id().as_str(),
            time.get()
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| Unavailable)?;
        tx.commit().await.map_err(|_| Unavailable)?;
        Ok(next)
    }

    async fn grant(
        &self,
        manager: Manager,
        route: &RecordRoute,
        rev: NonZeroU32,
        device_id: &str,
        time: UnixTimeMillis,
    ) -> Result<(), RouteError> {
        let tenant = manager.tenant_id().as_str();
        let device = route.device.as_str();
        let channel = route.channel.as_str();
        let number = i64::from(rev.get());
        let mut tx = self.manager_tx(&manager).await?;
        sqlx::query_file!(
            "src/ingestion/protocol_routing/record/head.sql",
            tenant,
            device,
            channel,
            number
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Unavailable)?
        .ok_or(Denied)?;
        sqlx::query_file!(
            "src/ingestion/protocol_routing/record/reserve.sql",
            tenant,
            device,
            device_id
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| Unavailable)?;
        sqlx::query_file!(
            "src/ingestion/protocol_routing/record/grant.sql",
            tenant,
            device,
            channel,
            number,
            device_id,
            manager.actor_id().as_str(),
            time.get()
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Unavailable)?
        .ok_or(Denied)?;
        tx.commit().await.map_err(|_| Unavailable)
    }

    async fn resolve(
        &self,
        tenant: &TenantId,
        route: &RecordRoute,
        device_id: &str,
    ) -> Result<RoutePin, RouteError> {
        let row = sqlx::query_file!(
            "src/ingestion/protocol_routing/record/resolve.sql",
            tenant.as_str(),
            route.device.as_str(),
            route.channel.as_str(),
            device_id
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| Unavailable)?
        .ok_or(Denied)?;
        Ok(RoutePin {
            channel: route.channel.clone(),
            revision: revision(row.revision)?,
            reader: RecordPins {
                package_id: row.protocol_package_id,
                package_version: row.protocol_package_version,
                digest: row.artifact_sha256.try_into().map_err(|_| Denied)?,
                world: row.wit_world,
                policy: row.policy_version.try_into().map_err(|_| Denied)?,
                execution: row.execution.try_into().map_err(|_| Denied)?,
            },
        })
    }
}
