//! Single-device FMS acceptance. Only this live callback can return
//! receipt bytes to the transport. Historical processing has no connection.
mod consumer;
pub use consumer::CanroverConsumer;
mod delivery;
mod normaliser;
pub use normaliser::CanroverCorrection;
mod state;
pub use state::{CanroverDeviceState, CanroverMetadata, CanroverStateReader, DeviceEvidence};
#[cfg(test)]
mod tests;

use super::{IsolatedLive, Routing, authorization, installed_worker};
use fleetiq_ingestion::{
    LiveExecutionFailure, ProtocolAdmissionWorld, ProtocolPackageRelease,
    mqtt::MqttAuthorizationError,
    mqtt::canrover::{
        BrokerPolicy, Commissioning, Committed, Effect as Action, Mapping, Publication, Session,
        Subscriber as Identity,
    },
};
use fleetiq_mqtt::{
    Failure::{self, Configuration, Rejected, Unavailable},
    canrover::{Config, Delivery, Effect, Handler, Publisher, Subscriber},
};
use fleetiq_postgres::{
    CanroverConnection, PostgresCanroverCommit, PostgresIngestionDiagnostics,
    PostgresProtocolRoutingRepository,
};
use fleetiq_protocol_sdk::live_wire::{ClassifiedRequest, LiveDisposition, LiveRequest};
use sqlx::{
    PgConnection, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use std::{fmt, time::Duration};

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
    adapter: Option<CanroverConnection>,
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
            transport: if mapping.norm.is_empty() {
                Subscriber::open(config)?
            } else {
                Subscriber::open_with_outbox(config)?
            },
            host,
            mapping,
            subscriber,
            execution: IsolatedLive::new(pool.clone(), worker),
            adapter: None,
            pool,
        })
    }

    /// Run one MQTT 5 connection with freshly audited effective grants. Drop
    /// the future to fence the connection. Process retained state, boot events and recovery.
    ///
    /// # Errors
    /// Only unavailability permits a bounded retry with fresh authority.
    /// Unsupported traffic and incomplete evidence require reconciliation.
    pub async fn serve(&mut self, policy: &BrokerPolicy) -> Result<(), Failure> {
        self.run(
            policy,
            Records::Boot,
            None::<fn(&mut PgConnection, Delivery<'_>) -> std::future::Ready<Result<(), Failure>>>,
        )
        .await
    }

    /// Serve one audited connection with the separately admitted
    /// `application-records` guest. Accept events, device alarms and diagnostics
    /// alongside state and recovery. No application consumer need be running.
    /// # Errors
    /// Same retry, cancellation and authorization rules as [`Self::serve`].
    pub async fn serve_application(&mut self, policy: &BrokerPolicy) -> Result<(), Failure> {
        self.run(
            policy,
            Records::Application,
            None::<fn(&mut PgConnection, Delivery<'_>) -> std::future::Ready<Result<(), Failure>>>,
        )
        .await
    }

    /// Serve one audited synthetic battery assignment with the combined
    /// application-records and battery-catalogue artifact. Supply the original
    /// provisioning instant and, if available, independently selected effective
    /// entry periods for the commissioned template. Keep these across restarts.
    /// # Errors
    /// Same retry, cancellation and authorization rules as [`Self::serve`].
    pub async fn serve_telemetry(
        &mut self,
        policy: &BrokerPolicy,
        provisioned: fleetiq_domain::UnixTimeMillis,
        template: Option<fleetiq_canrover::battery::equipment::Template<'_>>,
    ) -> Result<(), Failure> {
        self.run(
            policy,
            Records::Telemetry {
                provisioned,
                template,
            },
            None::<fn(&mut PgConnection, Delivery<'_>) -> std::future::Ready<Result<(), Failure>>>,
        )
        .await
    }

    /// Reinterpret a single retained T batch without connecting to the broker.
    /// Return the highest committed revision, including on an exact retry.
    /// Only the normaliser publisher can deliver pending telemetry.
    /// # Errors
    /// Rejects missing authority, incompatible input and conflicting evidence.
    /// Retry an uncertain commit or concurrent catalogue change with fresh grants.
    pub async fn correct_telemetry(
        &mut self,
        policy: &BrokerPolicy,
        boot: std::num::NonZeroU32,
        sequence: u32,
        correction: CanroverCorrection,
    ) -> Result<u32, Failure> {
        let routing = Routing::new(PostgresProtocolRoutingRepository::new(self.pool.clone()));
        let session = self.preflight(&routing, policy).await?;
        let permit = self.host.adapter_permit(&session).map_err(authorization)?;
        let result = normaliser::correct(
            &self.pool,
            &permit,
            boot,
            sequence,
            correction,
            self.max_payload,
            &self.execution,
        )
        .await;
        self.host.disconnect();
        result
    }

    /// Revisit all estimated T batches after new boot evidence. Run between
    /// connections with fresh grants. Each batch commits independently.
    /// # Errors
    /// Stop at the first failure. Repeating the pass preserves committed
    /// improvements and resumes any unfinished work.
    pub async fn refresh_telemetry_times(&mut self, policy: &BrokerPolicy) -> Result<(), Failure> {
        let routing = Routing::new(PostgresProtocolRoutingRepository::new(self.pool.clone()));
        let session = self.preflight(&routing, policy).await?;
        let permit = self.host.adapter_permit(&session).map_err(authorization)?;
        let result =
            normaliser::refresh_times(&self.pool, &permit, self.max_payload, &self.execution).await;
        self.host.disconnect();
        result
    }

    /// Run the same boot service with a trusted disposition for retained
    /// metadata and status in the isolated lab. Stage only this snapshot on
    /// the supplied transaction. Never commit it, interpret it as liveness,
    /// or perform external effects. The host rechecks ownership at commit and
    /// before settlement. Snapshots cannot produce application receipts.
    ///
    /// # Errors
    /// Staging failure stops the connection without settlement. All other
    /// errors and cancellation have the same semantics as [`Self::serve`].
    pub async fn serve_with_snapshots(
        &mut self,
        policy: &BrokerPolicy,
        stage_snapshot: impl AsyncFnMut(&mut PgConnection, Delivery<'_>) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        self.run(policy, Records::Boot, Some(stage_snapshot)).await
    }

    /// Create a private observer before serving. Pass fresh audited grants
    /// on each read. A reader never owns a connection or settlement right.
    /// # Errors
    /// Rejects uncommissioned assignments and unavailable authority.
    pub async fn state_reader(
        &mut self,
        policy: &BrokerPolicy,
    ) -> Result<CanroverStateReader, Failure> {
        let routing = Routing::new(PostgresProtocolRoutingRepository::new(self.pool.clone()));
        let session = self.preflight(&routing, policy).await?;
        let scope = self.host.state_scope(&session).map_err(authorization)?;
        self.host.disconnect();
        Ok(CanroverStateReader::new(self.pool.clone(), scope))
    }

    async fn preflight(
        &mut self,
        routing: &Routing,
        policy: &BrokerPolicy,
    ) -> Result<Session, Failure> {
        // CONNECT can resume queued traffic. Check the original assignment
        // before broker I/O, then mint a new epoch after fresh SUBACK.
        let preflight =
            self.host
                .commission(routing, self.mapping.clone(), policy, self.subscriber);
        tokio::time::timeout(Duration::from_secs(5), preflight)
            .await
            .map_err(|_| Unavailable)?
            .map_err(authorization)
    }

    async fn run(
        &mut self,
        policy: &BrokerPolicy,
        records: Records<'_>,
        stage_snapshot: Option<
            impl AsyncFnMut(&mut PgConnection, Delivery<'_>) -> Result<(), Failure>,
        >,
    ) -> Result<(), Failure> {
        let routing = Routing::new(PostgresProtocolRoutingRepository::new(self.pool.clone()));
        let session = self.preflight(&routing, policy).await?;
        let permit = self.host.adapter_permit(&session).map_err(authorization)?;
        let attempt = PostgresIngestionDiagnostics::new(self.pool.clone())
            .begin_canrover_connection(permit)
            .await;
        self.host.disconnect();
        self.adapter = Some(attempt.map_err(authorization)?);
        let result = Box::pin(self.transport.serve(Connection {
            host: &mut self.host,
            pool: self.pool.clone(),
            routing,
            mapping: self.mapping,
            subscriber: self.subscriber,
            policy,
            max_payload: self.max_payload,
            execution: &self.execution,
            session: None,
            adapter: self.adapter.clone(),
            records,
            stage_snapshot,
            seen: state::Seen::default(),
        }))
        .await;
        self.disconnected().await;
        result
    }

    async fn disconnected(&mut self) {
        if let Some(adapter) = &self.adapter {
            observe(adapter.disconnected()).await;
            self.adapter = None;
        }
    }

    /// Retire the local owner after stopping service. Drain cancelled child
    /// execution and close database connections before releasing the checkpoint.
    ///
    /// # Errors
    /// On timeout keep the route fenced until cleanup is confirmed.
    pub async fn close(mut self) -> Result<(), Failure> {
        tokio::time::timeout(Duration::from_secs(5), async {
            self.disconnected().await;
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
    ) -> Result<(LiveRequest, LiveDisposition), Failure>;
}

impl BootTurn for IsolatedLive {
    async fn execute(
        &self,
        release: &ProtocolPackageRelease,
        payload: &[u8],
    ) -> Result<(LiveRequest, LiveDisposition), Failure> {
        self.invoke_as(release, payload, &[], false, |request| {
            serde_json::to_vec(&ClassifiedRequest { classify: request })
        })
        .await
        .map_err(|error| match error {
            LiveExecutionFailure::Rejected => Rejected,
            LiveExecutionFailure::Unavailable => Unavailable,
        })
    }
}

#[cfg(test)]
async fn reject_snapshot(_: &mut PgConnection, _: Delivery<'_>) -> Result<(), Failure> {
    Err(Rejected)
}

#[derive(Clone, Copy)]
enum Records<'a> {
    Boot,
    Application,
    Telemetry {
        provisioned: fleetiq_domain::UnixTimeMillis,
        template: Option<fleetiq_canrover::battery::equipment::Template<'a>>,
    },
}

struct Connection<'a, E, S> {
    records: Records<'a>,
    stage_snapshot: Option<S>,
    seen: state::Seen,
    adapter: Option<CanroverConnection>,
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

impl<E, S> Drop for Connection<'_, E, S> {
    fn drop(&mut self) {
        self.host.disconnect();
    }
}

struct Confirmation {
    proof: Committed,
    timing: Option<ReceiptAttempt>,
}

impl Confirmation {
    fn unmeasured(proof: Committed) -> Self {
        Self {
            proof,
            timing: None,
        }
    }
}

impl fmt::Debug for Confirmation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Confirmation").finish_non_exhaustive()
    }
}

struct ReceiptAttempt {
    id: fleetiq_telemetry::AcceptedMessageId,
    outcome: fleetiq_postgres::BootOutcome,
    received: fleetiq_domain::UnixTimeMillis,
    recovery: bool,
}

impl<E: BootTurn, S> Handler for Connection<'_, E, S>
where
    S: AsyncFnMut(&mut PgConnection, Delivery<'_>) -> Result<(), Failure>,
{
    type Confirmation = Confirmation;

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
        self.refresh().await;
        Ok(())
    }

    async fn refresh(&self) {
        if let (Some(adapter), Some(session)) = (&self.adapter, &self.session)
            && let Ok(permit) = self.host.adapter_permit(session)
        {
            observe(adapter.subscribed(permit)).await;
        }
    }

    async fn publish_next(&mut self, sender: Publisher<'_>) -> Result<bool, Failure> {
        let adapter = self.adapter.as_ref().ok_or(Rejected)?;
        let permit = self
            .host
            .adapter_permit(self.session.as_ref().ok_or(Rejected)?)
            .map_err(authorization)?;
        let Some(pending) = adapter.pending(permit).await.map_err(authorization)? else {
            return Ok(false);
        };
        let payload = normaliser::encode(pending.body())?;
        if !sender.publish(pending.topic(), payload).await? {
            return Ok(false);
        }
        pending.acknowledge().await.map_err(authorization)?;
        Ok(true)
    }

    async fn commit(
        &mut self,
        input: Delivery<'_>,
    ) -> Result<(Confirmation, Option<Vec<u8>>), Failure> {
        let queued = input.topic.ends_with("/evt")
            || input.topic.ends_with("/recover")
            || (!matches!(self.records, Records::Boot)
                && (input.topic.ends_with("/diag") || input.topic.ends_with("/alm")))
            || (matches!(self.records, Records::Telemetry { .. })
                && (input.topic.ends_with("/tlm/live") || input.topic.ends_with("/tlm/hist")));
        if (!input.retained && !queued)
            || (input.retained && input.payload.is_empty() && self.stage_snapshot.is_some())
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
        // Resolve permits retention only on the commissioned QoS 1 meta
        // and status topics. They never enter the event journal.
        if input.retained {
            let Some(stage) = &mut self.stage_snapshot else {
                let (proof, receipt) = self.commit_snapshot(candidate, input).await?;
                return Ok((Confirmation::unmeasured(proof), receipt));
            };
            let mut tx = self.pool.begin().await.map_err(|_| Unavailable)?;
            stage(&mut tx, input).await?;
            let proof = self
                .host
                .commit(candidate, None, PostgresCanroverCommit::new(tx))
                .await
                .map_err(authorization)?;
            return Ok((Confirmation::unmeasured(proof), None));
        }
        self.commit_event(candidate, input).await
    }

    async fn receipt_observed(&self, confirmation: &Confirmation, latency: Duration) {
        if let (Some(adapter), Some(session), Some(attempt)) =
            (&self.adapter, &self.session, &confirmation.timing)
            && let Ok(permit) = self.host.adapter_permit(session)
        {
            observe(adapter.record_receipt(
                permit,
                &attempt.id,
                attempt.outcome,
                attempt.received,
                attempt.recovery,
                latency,
            ))
            .await;
        }
    }

    async fn authorize(
        &mut self,
        confirmation: &Confirmation,
        effect: Effect<'_>,
    ) -> Result<impl Sized + '_, Failure> {
        let (action, topic) = match effect {
            Effect::Receipt(topic) => (Action::Receipt, topic),
            Effect::Settle(topic) => (Action::Settle, topic),
        };
        let permit = self
            .host
            .authorize(&self.routing, &confirmation.proof, action)
            .await
            .map_err(authorization)?;
        if permit.topic() != topic {
            return Err(Rejected);
        }
        Ok(permit)
    }
}

fn received(input: &Delivery<'_>) -> Result<fleetiq_domain::UnixTimeMillis, Failure> {
    let millis = input
        .received
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| Unavailable)?
        .as_millis();
    Ok(fleetiq_domain::UnixTimeMillis::new(
        i64::try_from(millis).map_err(|_| Unavailable)?,
    ))
}

fn profile(mapping: &Mapping, max_payload: usize) -> fleetiq_canrover::BootProfile<'_> {
    fleetiq_canrover::BootProfile {
        org: &mapping.org,
        did: &mapping.device.client_id,
        max_payload,
        artifact_sha256: *mapping.route.release.artifact_digest().as_bytes(),
    }
}

// A missing observation ages out independently. Never extend the exchange
// deadline, start a detached writer or turn a failed write into evidence.
async fn observe(write: impl Future<Output = Result<(), MqttAuthorizationError>>) {
    if !matches!(
        tokio::time::timeout(Duration::from_secs(2), write).await,
        Ok(Ok(()))
    ) {
        eprintln!("MQTT connection evidence unavailable");
    }
}
