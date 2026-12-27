//! Recheck the pinned assignment in the same transaction as the host's work.
use super::{
    DeviceIdentityClaim, PgConnection, PostgresProtocolRoutingRepository, RegisteredIdentityChannel,
};
use fleetiq_ingestion::mqtt::{
    MqttAuthorizationError::{self, Denied, Unavailable},
    canrover::{CommitAuthority, Mapping, RouteCommit},
};
use sqlx::{Postgres, Transaction};
use std::fmt;

/// Owns the outer transaction. A successful savepoint would not prove commit.
pub struct PostgresCanroverCommit(Transaction<'static, Postgres>);

impl fmt::Debug for PostgresCanroverCommit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PostgresCanroverCommit")
            .finish_non_exhaustive()
    }
}

impl PostgresCanroverCommit {
    /// Transfer the staged delivery transaction from the trusted store.
    /// Use an outer READ COMMITTED transaction on the commissioning database.
    /// Stage only this input's work before transfer. The commit check locks the
    /// tenant first, then the route head and identifier, through commit. Keep
    /// other lock acquisition consistent with that order. On cancellation
    /// during commit, confirm the outcome on a newly authorized retry.
    pub const fn new(transaction: Transaction<'static, Postgres>) -> Self {
        Self(transaction)
    }
}

impl RouteCommit for PostgresCanroverCommit {
    async fn commit(
        mut self,
        authority: CommitAuthority<'_>,
    ) -> Result<(), MqttAuthorizationError> {
        Self::lock_assignment(&mut self.0, authority.mapping(), authority.registration()).await?;
        self.0.commit().await.map_err(|_| Unavailable)
    }
}

impl PostgresCanroverCommit {
    pub(in crate::ingestion) async fn lock_assignment(
        db: &mut PgConnection,
        mapping: &Mapping,
        (channel, claim): (&RegisteredIdentityChannel, &DeviceIdentityClaim),
    ) -> Result<(), MqttAuthorizationError> {
        let route = &mapping.route.route;
        let tenant = route.tenant_id.as_str();
        // Order suspension before route retirement and identifier reassignment.
        // Lock only mutable rows. The revision FK pins the communication device
        // and immutable admission, release and artifact checked at resolution.
        let active = sqlx::query_scalar!(
            "SELECT is_active FROM metadata.tenants WHERE tenant_id = $1 FOR SHARE",
            tenant
        )
        .fetch_optional(&mut *db)
        .await
        .map_err(|_| Unavailable)?;
        if active != Some(true) {
            return Err(Denied);
        }
        let current = sqlx::query_scalar!(
            r"
            SELECT h.revision
            FROM ingestion.protocol_route_heads h
                JOIN metadata.asset_external_identifiers i ON i.tenant_id = h.tenant_id
                    AND i.asset_id = h.device_asset_id
            WHERE h.tenant_id = $1
                AND h.device_asset_id = $2
                AND h.channel_id = $3
                AND i.identifier_kind = 'canrover'
                AND i.authority = $4
                AND i.identifier_value = $5 FOR SHARE OF h,
                i
            ",
            tenant,
            route.device_asset_id.as_str(),
            route.channel_id.as_str(),
            mapping.authority.as_str(),
            &mapping.device.client_id
        )
        .fetch_optional(&mut *db)
        .await
        .map_err(|_| Unavailable)?;
        if current != Some(i64::from(route.revision.get())) {
            return Err(Denied);
        }
        // A fresh READ COMMITTED statement sees the winner after a lock
        // wait. Reuse the full admission query on this transaction.
        let snapshot = PostgresProtocolRoutingRepository::lookup(db, channel, claim)
            .await
            .map_err(|_| Unavailable)?;
        if snapshot.as_ref() != Some(&mapping.route) {
            return Err(Denied);
        }
        Ok(())
    }
}
