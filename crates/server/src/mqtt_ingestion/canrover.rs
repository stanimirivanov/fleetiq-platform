//! Single-device FMS boot acceptance. Only this live callback can return
//! receipt bytes to the transport. Historical processing has no connection.
#[cfg(test)]
mod tests;

use super::{IsolatedLive, Routing, authorization, installed_worker};
use fleetiq_canrover::BootProfile;
use fleetiq_domain::UnixTimeMillis;
use fleetiq_ingestion::{
    LiveExecutionFailure, ProtocolAdmissionWorld, ProtocolPackageRelease,
    mqtt::canrover::{
        BrokerPolicy, Commissioning, Committed, Effect as Action, Mapping, Publication, Session,
        Subscriber as Identity, boot_message_id,
    },
};
use fleetiq_mqtt::{
    Failure::{self, Configuration, Rejected, Unavailable},
    canrover::{Config, Delivery, Effect, Handler, Subscriber},
};
use fleetiq_postgres::{BootPublication, PostgresProtocolRoutingRepository};
use fleetiq_protocol_sdk::live_wire::{LiveRequest, LiveResponse};
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use std::{
    fmt,
    time::{Duration, UNIX_EPOCH},
};

/// Opt-in Linux FMS subscriber for one fixed synthetic boot assignment.
/// Keep this owner across reconnects. Fence and retire it on policy changes.
pub struct CanroverSubscriber<'a> {
    transport: Subscriber,
    host: Commissioning,
    mapping: &'a Mapping,
    subscriber: Identity<'a>,
    max_payload: usize,
    pool: PgPool,
    execution: IsolatedLive,
}

impl fmt::Debug for CanroverSubscriber<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CanroverSubscriber").finish_non_exhaustive()
    }
}

impl<'a> CanroverSubscriber<'a> {
    /// Bind the independently authenticated broker context, complete retired
    /// DID list and trusted route to one checkpoint owner. Supply the verified
    /// endpoint and certificate for this subscriber in the transport config.
    ///
    /// # Errors
    /// Rejects incompatible assignments, workers, checkpoints or schema.
    /// No migrations, route activation or broker connections occur here.
    pub async fn open(
        config: Config,
        subscriber: Identity<'a>,
        mapping: &'a Mapping,
        retired: Vec<String>,
        database: PgConnectOptions,
    ) -> Result<Self, Failure> {
        let package = mapping.route.release.package();
        if !cfg!(target_os = "linux")
            || config.client_id != subscriber.peer.client_id
            || config.org != mapping.org
            || config.did != mapping.device.client_id
            || package.id().as_str() != "canrover.fms"
            || package.version().as_str() != "1"
            || !mapping.route.route.selection.as_ref().is_some_and(|s| {
                s.world == ProtocolAdmissionWorld::Identity && &s.package == package
            })
        {
            return Err(Configuration);
        }
        let worker = installed_worker().map_err(|_| Configuration)?;
        let host = Commissioning::new(subscriber.broker.into(), retired).map_err(authorization)?;
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .acquire_timeout(Duration::from_secs(3))
            .connect_lazy_with(
                database.options([("lock_timeout", "2s"), ("statement_timeout", "4s")]),
            );
        crate::SchemaMode::Check
            .prepare(&pool)
            .await
            .map_err(|_| Unavailable)?;
        Ok(Self {
            max_payload: config.max_payload,
            transport: Subscriber::open(config)?,
            host,
            mapping,
            subscriber,
            execution: IsolatedLive::new(pool.clone(), worker),
            pool,
        })
    }

    /// Run one MQTT 5 connection with freshly audited effective grants. Drop
    /// the future to fence the connection. Only boot events are supported.
    ///
    /// # Errors
    /// Only unavailability permits a bounded retry with fresh authority.
    /// Other traffic or conflicting evidence requires reconciliation.
    pub async fn serve(&mut self, policy: &BrokerPolicy) -> Result<(), Failure> {
        let routing = Routing::new(PostgresProtocolRoutingRepository::new(self.pool.clone()));
        // CONNECT can resume queued traffic. Check the original assignment
        // before broker I/O, then mint a new epoch after fresh SUBACK.
        let preflight =
            self.host
                .commission(&routing, self.mapping.clone(), policy, self.subscriber);
        tokio::time::timeout(Duration::from_secs(5), preflight)
            .await
            .map_err(|_| Unavailable)?
            .map_err(authorization)?;
        self.host.disconnect();
        self.transport
            .serve(Connection {
                host: &mut self.host,
                pool: self.pool.clone(),
                routing,
                mapping: self.mapping,
                subscriber: self.subscriber,
                policy,
                max_payload: self.max_payload,
                execution: &self.execution,
                session: None,
            })
            .await
    }

    /// Retire the local owner after stopping service. Drain cancelled child
    /// execution and close database connections before releasing the checkpoint.
    ///
    /// # Errors
    /// On timeout keep the route fenced until cleanup is confirmed.
    pub async fn close(self) -> Result<(), Failure> {
        tokio::time::timeout(Duration::from_secs(5), async {
            self.execution.drain().await;
            self.pool.close().await;
        })
        .await
        .map_err(|_| Unavailable)
    }
}

trait BootTurn {
    async fn execute(
        &self,
        release: &ProtocolPackageRelease,
        payload: &[u8],
    ) -> Result<(LiveRequest, LiveResponse), Failure>;
}

impl BootTurn for IsolatedLive {
    async fn execute(
        &self,
        release: &ProtocolPackageRelease,
        payload: &[u8],
    ) -> Result<(LiveRequest, LiveResponse), Failure> {
        self.invoke(release, payload, &[], false)
            .await
            .map_err(|error| match error {
                LiveExecutionFailure::Rejected => Rejected,
                LiveExecutionFailure::Unavailable => Unavailable,
            })
    }
}

struct Connection<'a, E> {
    host: &'a mut Commissioning,
    pool: PgPool,
    routing: Routing,
    mapping: &'a Mapping,
    subscriber: Identity<'a>,
    policy: &'a BrokerPolicy,
    max_payload: usize,
    execution: &'a E,
    session: Option<Session>,
}

impl<E> Drop for Connection<'_, E> {
    fn drop(&mut self) {
        self.host.disconnect();
    }
}

impl<E: BootTurn> Handler for Connection<'_, E> {
    type Confirmation = Committed;

    async fn subscribed(&mut self, _resumed: bool) -> Result<(), Failure> {
        self.session = Some(
            self.host
                .commission(
                    &self.routing,
                    self.mapping.clone(),
                    self.policy,
                    self.subscriber,
                )
                .await
                .map_err(authorization)?,
        );
        Ok(())
    }

    async fn commit(
        &mut self,
        input: Delivery<'_>,
    ) -> Result<(Committed, Option<Vec<u8>>), Failure> {
        if !input.topic.ends_with("/evt")
            || input.payload.is_empty()
            || input.payload.len() > self.max_payload
        {
            return Err(Rejected);
        }
        let publication = Publication {
            topic: input.topic,
            qos: input.qos,
            retained: input.retained,
        };
        let candidate = self
            .host
            .resolve(
                &self.routing,
                self.session.as_ref().ok_or(Rejected)?,
                publication,
            )
            .await
            .map_err(authorization)?;
        let mapping = self.mapping;
        let route = &mapping.route.route;
        let release = &mapping.route.release;
        let (request, response) = self.execution.execute(release, input.payload).await?;
        let profile = BootProfile {
            org: &mapping.org,
            did: &mapping.device.client_id,
            max_payload: self.max_payload,
            artifact_sha256: *release.artifact_digest().as_bytes(),
        };
        let event = profile
            .validate_live(input.topic, &request, response)
            .map_err(|_| Rejected)?;
        let key = event.identity();
        let id = boot_message_id(
            &route.tenant_id,
            &route.device_asset_id,
            key.organisation(),
            key.device_id(),
            key.boot(),
            key.sequence(),
        )
        .map_err(|_| Rejected)?;
        let millis = input
            .received
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Unavailable)?
            .as_millis();
        let record = BootPublication {
            id: &id,
            boot: key.boot(),
            sequence: key.sequence(),
            received: UnixTimeMillis::new(i64::try_from(millis).map_err(|_| Unavailable)?),
            payload: event.publication(),
            history: event.history(),
            stable: event.stable().as_bytes(),
        };
        let tx = record
            .stage(&self.pool, &candidate, |bytes, history| {
                bytes.len() <= self.max_payload && event.matches_original(bytes, history)
            })
            .await
            .map_err(authorization)?;
        let committed = self
            .host
            .commit(candidate, Some(key.device_id()), tx)
            .await
            .map_err(authorization)?;
        Ok((committed, Some(event.accepted_receipt())))
    }

    async fn authorize(
        &mut self,
        proof: &Committed,
        effect: Effect<'_>,
    ) -> Result<impl Sized + '_, Failure> {
        let (action, topic) = match effect {
            Effect::Receipt(topic) => (Action::Receipt, topic),
            Effect::Settle(topic) => (Action::Settle, topic),
        };
        let permit = self
            .host
            .authorize(&self.routing, proof, action)
            .await
            .map_err(authorization)?;
        if permit.topic() != topic {
            return Err(Rejected);
        }
        Ok(permit)
    }
}
