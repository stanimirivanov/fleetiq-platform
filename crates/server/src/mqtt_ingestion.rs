//! Explicit single-gateway composition. The historical worker has no broker handle.
mod config;

use crate::tcp_ingestion::executor::{IsolatedLive, installed_worker};
use fleetiq_domain::{TenantId, UnixTimeMillis};
use fleetiq_ingestion::{
    LiveExecutionFailure, ProtocolChannelId, ProtocolRoutingService,
    mqtt::{MqttAuthorizationError, MqttCandidate, MqttCommissioning, MqttDelivery},
};
use fleetiq_mqtt::{Failure, Handler};
use fleetiq_postgres::{
    PostgresProtocolRoutingRepository, PostgresReplayError, PostgresReplayRepository,
};
use fleetiq_protocol_sdk::DeviceIdentityClaim;
use sha2::{Digest, Sha256};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::time::timeout;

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
            execution: execution.clone(),
            replay: PostgresReplayRepository::new(pool.clone()),
        };
        Ok::<_, Failure>((config, handler))
    };
    let serve = tokio::select! {
        biased;
        () = crate::runtime::shutdown_signal() => Ok(()),
        result = async {
            let (config, handler) = timeout(Duration::from_secs(5), startup)
                .await.map_err(|_| Failure::Unavailable)??;
            Box::pin(fleetiq_mqtt::run(config, handler, std::future::pending())).await
        } => result,
    };
    timeout(Duration::from_secs(5), async {
        execution.drain().await;
        pool.close().await;
    })
    .await
    .map_err(|_| Failure::Unavailable)?;
    serve
}

struct Gateway {
    routing: Routing,
    registry: MqttCommissioning,
    broker: String,
    principal: String,
    client_id: String,
    tenant: TenantId,
    channel: ProtocolChannelId,
}

struct Subscriber {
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
