//! Single-owner MQTT 5 transport for independent software profiles.
//! Every poller, delivery and confirmation dies with its connection.
pub mod canrover;
mod session;
mod store;

use rumqttc::{AckMode, MqttOptions, Transport};
use std::{
    fmt,
    path::PathBuf,
    time::{Duration, SystemTime},
};
use tokio::time::sleep;

/// Deployment inputs for one audited adapter binding. PEM bytes never enter diagnostics.
pub struct Config {
    /// Broker name or IP covered by the server certificate.
    pub host: String,
    /// Dedicated TLS listener.
    pub port: u16,
    /// Fixed adapter identifier.
    pub client_id: String,
    /// One exact commissioned uplink.
    pub uplink: String,
    /// Private trust roots.
    pub ca: Vec<u8>,
    /// Adapter certificate chain.
    pub certificate: Vec<u8>,
    /// Adapter signing key.
    pub private_key: Vec<u8>,
    /// Exclusive private local directory for this connection profile.
    pub session_dir: PathBuf,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config").finish_non_exhaustive()
    }
}

/// Redacted process result. Only unavailability permits automatic retries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    /// Permanent delivery denial. Isolate this route.
    Rejected,
    /// Network, transient processing or uncertain commit failure.
    Unavailable,
    /// Lost, incomplete or inaccessible checkpoint. Reconcile before restarting.
    Session,
    /// Invalid private transport configuration or negotiated limits.
    Configuration,
}
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MQTT {self:?}")
    }
}
impl std::error::Error for Failure {}

/// Observations apply only to the authenticated adapter–broker hop.
/// No publisher, Will or historical delivery establishes device liveness.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Observation {
    /// The broker accepted the connection and negotiated limits.
    Connected,
    /// The exact subscription was granted, or a broker reply refreshed that grant.
    Subscribed,
    /// The local owner has dropped this connection and its callbacks.
    Disconnected,
}

/// Trusted live acceptance boundary. No method may detach a reply task.
/// Futures run inline with an independent poller and must yield during I/O.
#[allow(
    async_fn_in_trait,
    reason = "The connection owner polls both callbacks locally without spawning them"
)]
pub trait Handler {
    /// Private evidence of one exact committed delivery.
    type Confirmation;
    /// Allocate an observation generation before each connection attempt.
    async fn begin_connection(&mut self) {}
    /// Record advisory evidence. Slow writes may be canceled or coalesced.
    async fn observe(&self, _event: Observation) {}
    /// Commit with the PUBLISH arrival time, then reauthorize immediately before subscriber ACK.
    /// # Errors
    /// Any failure suppresses both effects.
    async fn accept(
        &self,
        topic: &str,
        payload: &[u8],
        received: SystemTime,
    ) -> Result<Self::Confirmation, Failure>;
    /// Reauthorize after the subscriber ACK and construct the exact receipt.
    /// # Errors
    /// Any failure suppresses publication.
    async fn receipt(&self, confirmation: Self::Confirmation) -> Result<[u8; 50], Failure>;
}

/// Serve one profile until cancellation or a terminal failure. Shutdown drops
/// the entire connection, including undrained requests and incomplete callbacks.
/// # Errors
/// Returns a redacted failure on invalid setup, rejected traffic, lost session
/// ownership or six consecutive failed exchanges.
pub async fn run(
    config: Config,
    mut handler: impl Handler,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Failure> {
    tokio::select! {
        biased;
        () = shutdown => {
            handler.observe(Observation::Disconnected).await;
            Ok(())
        },
        result = serve(config, &mut handler) => result,
    }
}

async fn serve(config: Config, handler: &mut impl Handler) -> Result<(), Failure> {
    let Config {
        host,
        port,
        client_id,
        uplink,
        ca,
        certificate,
        private_key,
        session_dir,
    } = config;
    if host.trim().is_empty()
        || port == 0
        || client_id.is_empty()
        || client_id.len() > 512
        || ca.is_empty()
        || certificate.is_empty()
        || private_key.is_empty()
        || uplink.len() > 96
        || !uplink.starts_with("fiq/v1/")
        || uplink.contains(['+', '#', '\0'])
    {
        return Err(Failure::Configuration);
    }
    let receipt = format!(
        "{}/receipt",
        uplink.strip_suffix("/up").ok_or(Failure::Configuration)?
    );
    let scope = format!("{host}:{port}/{uplink}");
    let store = store::Store::open(
        &session_dir,
        scope.clone(),
        client_id.clone(),
        Some(&uplink),
    )
    .map_err(|_| Failure::Session)?;
    let mut options = MqttOptions::new(client_id, (host, port));
    options
        .set_transport(Transport::tls(ca, Some((certificate, private_key)), None))
        .set_keep_alive(2)
        .set_clean_start(false)
        .set_ack_mode(AckMode::Manual)
        .set_receive_maximum(Some(1))
        .set_max_packet_size(Some(1024))
        .set_topic_alias_max(Some(0))
        .set_outgoing_inflight_upper_limit(1)
        .set_read_batch_size(1)
        .set_session_expiry_interval(Some(3600))
        .set_session_store_scope(scope)
        .set_session_store(store);
    let mut progress = session::Progress::default();
    loop {
        handler.begin_connection().await;
        let result =
            session::connect(options.clone(), &uplink, &receipt, handler, &mut progress).await;
        handler.observe(Observation::Disconnected).await;
        match result {
            Err(Failure::Unavailable) if progress.failures < 5 => {
                eprintln!("MQTT unavailable, retrying");
                let half = 500_u64 << progress.failures;
                progress.failures += 1;
                let jitter = getrandom::u64().map_err(|_| Failure::Unavailable)? % (half + 1);
                sleep(Duration::from_millis(half + jitter)).await;
            }
            result => return result,
        }
    }
}
