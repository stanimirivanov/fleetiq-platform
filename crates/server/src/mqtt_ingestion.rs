//! Explicit single-gateway composition. The historical worker has no broker handle.
mod canrover;
pub use canrover::{
    CanroverConsumer, CanroverCorrection, CanroverDeviceState, CanroverMetadata,
    CanroverStateReader, CanroverSubscriber, DeviceEvidence,
};
mod config;

use crate::tcp_ingestion::executor::{IsolatedLive, installed_worker};
use fleetiq_domain::{TenantId, UnixTimeMillis};
use fleetiq_ingestion::{
    LiveExecutionFailure, MqttBinding, MqttConnectionState, ProtocolChannelId,
    ProtocolRoutingService,
    mqtt::{MqttAuthorizationError, MqttCandidate, MqttCommissioning, MqttDelivery},
};
use fleetiq_mqtt::{Failure, Handler, Observation};
use fleetiq_postgres::{
    MqttConnection, PostgresIngestionDiagnostics, PostgresProtocolRoutingRepository,
    PostgresReplayError, PostgresReplayRepository,
};
use fleetiq_protocol_sdk::DeviceIdentityClaim;
use sha2::{Digest, Sha256};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::time::{Instant, timeout, timeout_at};

type Routing = ProtocolRoutingService<PostgresProtocolRoutingRepository>;

/// Run the opt-in Linux MQTT gateway until SIGINT, SIGTERM or a terminal failure.
/// # Errors
/// Returns a redacted category on invalid configuration, unavailable schema,
/// failed authorization or transport failure. Never migrates the database.
pub async fn run_mqtt_ingestion() -> Result<(), Failure> {
    let deployment = config::Deployment::load()?;
    let database = std::env::var("DATABASE_URL").map_err(|_| Failure::Configuration)?;
    if !cfg!(target_os = "linux") || database.trim().is_empty() {
        return Err(Failure::Configuration);
    }
    let worker = installed_worker().map_err(|_| Failure::Configuration)?;
    // Dropping a SQLx query can leave rollback queued behind the running
    // statement. Bound the backend itself, including on replacement connections.
    let options = database
        .parse::<PgConnectOptions>()
        .map_err(|_| Failure::Configuration)?
        .options([("lock_timeout", "2s"), ("statement_timeout", "4s")]);
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_secs(3))
        .connect_lazy_with(options);
    let execution = IsolatedLive::new(pool.clone(), worker);
    let startup = async {
        crate::SchemaMode::Check
            .prepare(&pool)
            .await
            .map_err(|_| Failure::Unavailable)?;
        let routing = Routing::new(PostgresProtocolRoutingRepository::new(pool.clone()));
        let (config, gateway) = deployment.commission(routing).await?;
        let handler = Subscriber {
            gateway,
            diagnostics: PostgresIngestionDiagnostics::new(pool.clone()),
            connection: None,
            execution: execution.clone(),
            replay: PostgresReplayRepository::new(pool.clone()),
        };
        Ok::<_, Failure>((config, handler))
    };
    lifecycle(startup, crate::runtime::shutdown_signal(), async {
        execution.drain().await;
        pool.close().await;
    })
    .await
}

async fn lifecycle(
    startup: impl Future<Output = Result<(fleetiq_mqtt::Config, impl Handler), Failure>>,
    signal: impl Future<Output = ()>,
    cleanup: impl Future<Output = ()>,
) -> Result<(), Failure> {
    const BUDGET: Duration = Duration::from_secs(5);
    // The transport records disconnect evidence before returning. Start the
    // budget at signal delivery so that write also consumes cleanup time.
    let mut deadline = None;
    let serve = {
        let mut shutdown = std::pin::pin!(async {
            signal.await;
            deadline = Some(Instant::now() + BUDGET);
        });
        let ready = tokio::select! {
            biased;
            () = &mut shutdown => None,
            result = timeout(Duration::from_secs(5), startup) => Some(result),
        };
        match ready {
            Some(Ok(Ok((config, handler)))) => {
                Box::pin(fleetiq_mqtt::run(config, handler, shutdown)).await
            }
            Some(Ok(Err(error))) => Err(error),
            Some(Err(_)) => Err(Failure::Unavailable),
            None => Ok(()),
        }
    };
    timeout_at(deadline.unwrap_or_else(|| Instant::now() + BUDGET), cleanup)
        .await
        .map_err(|_| Failure::Unavailable)?;
    serve
}

struct Gateway {
    binding: MqttBinding,
    routing: Routing,
    registry: MqttCommissioning,
    broker: String,
    principal: String,
    client_id: String,
    tenant: TenantId,
    channel: ProtocolChannelId,
}

struct Subscriber {
    diagnostics: PostgresIngestionDiagnostics,
    connection: Option<MqttConnection>,
    gateway: Gateway,
    execution: IsolatedLive,
    replay: PostgresReplayRepository,
}

// A callback cannot be cloned, recovered from history or constructed by a guest.
struct Confirmed {
    candidate: MqttCandidate,
    claim: DeviceIdentityClaim,
    key: [u8; 16],
    digest: [u8; 32],
}

fn authorization(error: MqttAuthorizationError) -> Failure {
    match error {
        MqttAuthorizationError::Denied => Failure::Rejected,
        MqttAuthorizationError::Unavailable => Failure::Unavailable,
    }
}

impl Handler for Subscriber {
    type Confirmation = Confirmed;

    async fn begin_connection(&mut self) {
        // A missing generation disables evidence for this attempt. Never
        // attribute a new connection to the last successfully allocated one.
        self.connection = None;
        match timeout(
            Duration::from_secs(2),
            self.diagnostics
                .begin_mqtt_connection(&self.gateway.binding),
        )
        .await
        {
            Ok(Ok(connection)) => self.connection = Some(connection),
            _ => eprintln!("MQTT connection evidence unavailable"),
        }
    }

    async fn observe(&self, event: Observation) {
        let Some(connection) = &self.connection else {
            return;
        };
        let state = match event {
            Observation::Connected => MqttConnectionState::Connected,
            Observation::Subscribed => MqttConnectionState::Subscribed,
            Observation::Disconnected => MqttConnectionState::Disconnected,
        };
        if !matches!(
            timeout(Duration::from_secs(2), connection.observe(state)).await,
            Ok(Ok(()))
        ) {
            eprintln!("MQTT observation unavailable");
        }
    }

    async fn accept(
        &self,
        topic: &str,
        payload: &[u8],
        received: SystemTime,
    ) -> Result<Confirmed, Failure> {
        let millis = received
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Failure::Unavailable)?
            .as_millis();
        let received =
            UnixTimeMillis::new(i64::try_from(millis).map_err(|_| Failure::Unavailable)?);
        let g = &self.gateway;
        // The transport rejects non-QoS-1, retain and any properties before
        // calling this boundary. Scope comes only from the commissioned client.
        let delivery = MqttDelivery {
            broker: &g.broker,
            adapter_principal: &g.principal,
            adapter_client_id: &g.client_id,
            tenant: &g.tenant,
            channel: &g.channel,
            topic,
            qos: 1,
            retained: false,
            has_properties: false,
        };
        let candidate = g
            .registry
            .resolve(&g.routing, delivery)
            .await
            .map_err(authorization)?;
        let fields = candidate.binding().fields();
        let (request, response) = self
            .execution
            .invoke(&fields.route.release, payload, &[], true)
            .await
            .map_err(|e| match e {
                LiveExecutionFailure::Rejected => Failure::Rejected,
                LiveExecutionFailure::Unavailable => Failure::Unavailable,
            })?;
        let (claim, _) = fleetiq_protocol_host::mqtt_gateway::validate_live(
            &request,
            response,
            &fields.identifier,
        )
        .map_err(|_| Failure::Rejected)?;
        let permit = g
            .registry
            .authorize(&g.routing, &candidate, &claim)
            .await
            .map_err(authorization)?;
        let accepted = self
            .replay
            .accept_mqtt(permit.binding(), payload, received)
            .await
            .map_err(|error| {
                if matches!(error, PostgresReplayError::Backpressure) {
                    eprintln!("MQTT admission paused for replay backlog");
                }
                Failure::Unavailable
            })?;
        if accepted.is_none() {
            eprintln!("MQTT acceptance denied");
            return Err(Failure::Rejected);
        }
        let key = payload
            .get(1..17)
            .and_then(|b| b.try_into().ok())
            .ok_or(Failure::Rejected)?;
        let digest = Sha256::digest(payload).into();
        g.registry
            .authorize(&g.routing, &candidate, &claim)
            .await
            .map_err(authorization)?;
        Ok(Confirmed {
            candidate,
            claim,
            key,
            digest,
        })
    }

    async fn receipt(&self, confirmed: Confirmed) -> Result<[u8; 50], Failure> {
        let g = &self.gateway;
        // The adapter derives the same exact /receipt path from the validated
        // uplink. No inbound response address or guest reply can reach it.
        g.registry
            .authorize(&g.routing, &confirmed.candidate, &confirmed.claim)
            .await
            .map_err(authorization)?;
        let mut bytes = [0; 50];
        bytes[..2].copy_from_slice(&[1, 1]);
        bytes[2..18].copy_from_slice(&confirmed.key);
        bytes[18..].copy_from_slice(&confirmed.digest);
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::sleep;

    struct SlowDisconnect;

    impl Handler for SlowDisconnect {
        type Confirmation = ();

        async fn observe(&self, event: Observation) {
            assert_eq!(event, Observation::Disconnected);
            sleep(Duration::from_secs(2)).await;
        }

        fn accept(
            &self,
            _: &str,
            _: &[u8],
            _: SystemTime,
        ) -> impl Future<Output = Result<(), Failure>> {
            std::future::ready(Err(Failure::Configuration))
        }

        fn receipt(&self, (): ()) -> impl Future<Output = Result<[u8; 50], Failure>> {
            std::future::ready(Err(Failure::Configuration))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn disconnect_observation_and_cleanup_share_shutdown_budget() {
        let config = fleetiq_mqtt::Config {
            host: String::new(),
            port: 0,
            client_id: String::new(),
            uplink: String::new(),
            ca: vec![],
            certificate: vec![],
            private_key: vec![],
            session_dir: std::path::PathBuf::new(),
        };
        let start = Instant::now();
        let stop = tokio::sync::Notify::new();
        let result = lifecycle(
            async {
                stop.notify_one();
                Ok((config, SlowDisconnect))
            },
            stop.notified(),
            async {
                assert_eq!(start.elapsed(), Duration::from_secs(2));
                sleep(Duration::from_secs(4)).await;
            },
        )
        .await;
        assert_eq!(result, Err(Failure::Unavailable));
        assert_eq!(start.elapsed(), Duration::from_secs(5));
    }
}
