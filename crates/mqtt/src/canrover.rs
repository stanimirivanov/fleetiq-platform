//! Opt-in FMS v1 subscriber for one commissioned synthetic device.
//! The caller owns commissioning and durable disposition. This transport
//! owns exact subscriptions, manual settlement and connection-local effects.
mod connection;
pub use connection::Publisher;

use crate::{Failure, store::Store};
use rumqttc::{AckMode, MqttOptions, Transport};
use std::{fmt, path::PathBuf, time::SystemTime};

pub(super) const INPUTS: [&str; 8] = [
    "status", "meta", "tlm/live", "tlm/hist", "evt", "alm", "diag", "recover",
];
const PUBLISH_IDS: u16 = 1024;

pub(super) fn output(prefix: &str, topic: &str, size: usize) -> bool {
    matches!(topic.strip_prefix(prefix), Some("tlm" | "alm" | "evt"))
        && (1..=16_384).contains(&size)
}

const EXPIRY: u32 = 86_400;
// Fixed header (including three remaining-length octets), prefixed topic,
// packet identifier and zero property length.
const PACKET: u32 = 16_384 + 4 + 2 + 96 + 2 + 1;

/// Private inputs from the trusted owner of one immutable assignment.
pub struct Config {
    /// Verified broker name or IP.
    pub host: String,
    /// Dedicated mutual TLS listener.
    pub port: u16,
    /// Fixed normaliser client identity.
    pub client_id: String,
    /// Commissioned organisation segment.
    pub org: String,
    /// Registered device client identity.
    pub did: String,
    /// Device payload limit in bytes, normally 1,400.
    pub max_payload: usize,
    /// Private trust roots.
    pub ca: Vec<u8>,
    /// Normaliser certificate chain.
    pub certificate: Vec<u8>,
    /// Normaliser signing key.
    pub private_key: Vec<u8>,
    /// Exclusive private checkpoint directory for this assignment.
    pub session_dir: PathBuf,
}

/// Original delivery evidence. Retained state cannot prove liveness.
pub struct Delivery<'a> {
    /// Exact inbound topic.
    pub topic: &'a str,
    /// Untrusted original bytes.
    pub payload: &'a [u8],
    /// Delivered quality of service.
    pub qos: u8,
    /// Retain As Published flag.
    pub retained: bool,
    /// Broker retransmission hint, never a record identity.
    pub duplicate: bool,
    /// Host time at receipt, including deliveries ahead of the grant.
    pub received: SystemTime,
}

/// Single effect and the exact topic its permit must cover.
pub enum Effect<'a> {
    /// Non-retained application receipt publication.
    Receipt(&'a str),
    /// Subscriber acknowledgement of the original input.
    Settle(&'a str),
}

/// Trusted callbacks owned by one connection. Never detach work or reuse
/// confirmations. Drop must fence this epoch, including on cancellation.
#[allow(
    async_fn_in_trait,
    reason = "The owner polls callbacks locally alongside the network"
)]
pub trait Handler {
    /// Private proof of a confirmed disposition on this epoch.
    type Confirmation;

    /// Finish commissioning after all eight fresh grants.
    /// # Errors
    /// Fail closed on any mismatch with independent authority.
    async fn subscribed(&mut self, resumed: bool) -> Result<(), Failure>;

    /// Advisory broker keepalive after subscription. Coalesced while busy
    /// and cancelled immediately by a delivery or disconnect.
    async fn refresh(&self) {}

    /// Elapsed subscriber time through a successful application receipt PUBACK.
    /// Best effort after manual settlement. Cancelled by the next exchange.
    async fn receipt_observed(&self, _proof: &Self::Confirmation, _latency: std::time::Duration) {}

    /// Attempt one committed output under fresh authority. Return `true`
    /// only after a matching successful PUBACK and durable progress.
    /// Return `false` when idle or if the broker replies with
    /// `NoMatchingSubscribers` or `QuotaExceeded`. Both replies leave the
    /// output pending for retry on the same connection under fresh authority.
    /// # Errors
    /// Propagate any other rejection or uncertain exchange and stop this epoch.
    async fn publish_next(&mut self, _sender: Publisher<'_>) -> Result<bool, Failure> {
        Ok(false)
    }

    /// Resolve and commit this input. Return a deterministic CBOR receipt
    /// only for an eligible terminal outcome. The transport treats it as opaque.
    /// # Errors
    /// Rollback or uncertainty must return an error to suppress both effects.
    async fn commit(
        &mut self,
        input: Delivery<'_>,
    ) -> Result<(Self::Confirmation, Option<Vec<u8>>), Failure>;

    /// Check current authority and exact destination. The returned permit
    /// remains borrowed through the operation, including broker confirmation.
    /// # Errors
    /// Refuse stale sessions, changed grants or mismatched topics.
    async fn authorize(
        &mut self,
        confirmation: &Self::Confirmation,
        effect: Effect<'_>,
    ) -> Result<impl Sized + '_, Failure>;
}

/// Exclusive checkpoint owner. Reuse across reconnects on the same assignment.
pub struct Subscriber {
    options: MqttOptions,
    prefix: String,
    normaliser: Option<String>,
    max_payload: usize,
    inbound: connection::Window,
    receipts: connection::Window,
}

macro_rules! redacted {
    ($($name:ty),+) => {$(
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name)).finish_non_exhaustive()
            }
        }
    )+};
}
redacted!(Config, Subscriber, Delivery<'_>, Effect<'_>);

struct Endpoint {
    host: String,
    port: u16,
    client_id: String,
    org: String,
    did: String,
    max_payload: usize,
    session_dir: PathBuf,
    transport: Transport,
}

impl Subscriber {
    /// Lock the private session before opening a network connection.
    /// # Errors
    /// Rejects invalid FMS settings or inaccessible checkpoints.
    pub fn open(config: Config) -> Result<Self, Failure> {
        Self::configured(config, false)
    }

    /// Open a dedicated checkpoint for a database-backed normaliser.
    /// Use the same mode on every reconnect. The caller must retry every
    /// unfinished output from durable storage via [`Handler::publish_next`].
    /// # Errors
    /// Rejects invalid FMS settings or inaccessible checkpoints.
    pub fn open_with_outbox(config: Config) -> Result<Self, Failure> {
        Self::configured(config, true)
    }

    fn configured(config: Config, outbox: bool) -> Result<Self, Failure> {
        let Config {
            host,
            port,
            client_id,
            org,
            did,
            max_payload,
            ca,
            certificate,
            private_key,
            session_dir,
        } = config;
        if ca.is_empty() || certificate.is_empty() || private_key.is_empty() {
            return Err(Failure::Configuration);
        }
        Self::session(
            Endpoint {
                host,
                port,
                client_id,
                org,
                did,
                max_payload,
                session_dir,
                transport: Transport::tls(ca, Some((certificate, private_key)), None),
            },
            outbox,
            "fms",
        )
    }

    /// Dedicated, unauthenticated engineering bench. Never use for a trusted route.
    /// Only the separate bench executable selects this checkpoint namespace.
    /// # Errors
    /// Rejects invalid run identities, topics or unavailable local checkpoints.
    #[cfg(feature = "plaintext-bench")]
    pub fn open_plaintext_bench(
        host: std::net::Ipv4Addr,
        run: &str,
        org: &str,
        did: &str,
    ) -> Result<Self, Failure> {
        Self::bench(host, 1883, run, org, did, "engineering-plaintext")
    }

    /// Dedicated J3 subscriber. The login travels in cleartext on this test-only connection.
    /// # Errors
    /// Rejects invalid bench settings, empty credentials or inaccessible checkpoints.
    #[cfg(feature = "plaintext-bench")]
    pub fn open_adapted_j3(
        host: std::net::Ipv4Addr,
        port: u16,
        run: &str,
        org: &str,
        did: &str,
        username: String,
        password: String,
    ) -> Result<Self, Failure> {
        if [&username, &password]
            .iter()
            .any(|s| s.len() > 4096 || s.trim().is_empty() || s.chars().any(char::is_control))
        {
            return Err(Failure::Configuration);
        }
        let mut subscriber = Self::bench(host, port, run, org, did, "engineering-adapted-j3")?;
        subscriber.options.set_credentials(username, password);
        Ok(subscriber)
    }

    #[cfg(feature = "plaintext-bench")]
    fn bench(
        host: std::net::Ipv4Addr,
        port: u16,
        run: &str,
        org: &str,
        did: &str,
        namespace: &str,
    ) -> Result<Self, Failure> {
        if run.len() != 32
            || !run.bytes().all(|b| b.is_ascii_hexdigit())
            || host.is_multicast()
            || host.is_unspecified()
            || host.is_broadcast()
            || host.is_link_local()
        {
            return Err(Failure::Configuration);
        }
        Self::session(
            Endpoint {
                host: host.to_string(),
                port,
                client_id: format!("fiq-bench-{run}"),
                org: org.into(),
                did: did.into(),
                max_payload: 1400,
                session_dir: Store::bench_directory().map_err(|_| Failure::Session)?,
                transport: Transport::tcp(),
            },
            false,
            namespace,
        )
    }

    fn session(endpoint: Endpoint, outbox: bool, namespace: &str) -> Result<Self, Failure> {
        let Endpoint {
            host,
            port,
            client_id,
            org,
            did,
            max_payload,
            session_dir,
            transport,
        } = endpoint;
        if host.trim().is_empty()
            || host.len() > 255
            || host.contains(['/', '\0'])
            || port == 0
            || client_id.is_empty()
            || client_id.len() > 512
            || client_id.contains(['/', '\0'])
            || client_id == did
            || !(512..=16_384).contains(&max_payload)
            || !(2..=16).contains(&org.len())
            || !org
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || !(3..=32).contains(&did.len())
            || did.starts_with('-')
            || !did
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(Failure::Configuration);
        }
        let prefix = format!("fms/v1/{org}/dev/{did}/");
        let scope = format!("{namespace}/{host}:{port}/{client_id}/{prefix}{max_payload}");
        let normaliser = outbox.then(|| format!("fms/v1/{org}/norm/{did}/"));
        let mut store = Store::open(&session_dir, scope.clone(), client_id.clone(), None)
            .map_err(|_| Failure::Session)?;
        if let Some(output) = &normaliser {
            store.outbox(&prefix, output);
        }
        let mut options = MqttOptions::new(client_id, (host, port));
        options
            .set_transport(transport)
            .set_keep_alive(2)
            .set_clean_start(false)
            .set_ack_mode(AckMode::Manual)
            .set_receive_maximum(Some(1))
            .set_max_packet_size(Some(PACKET))
            .set_topic_alias_max(Some(0))
            .set_outgoing_inflight_upper_limit(if outbox { PUBLISH_IDS } else { 1 })
            .set_read_batch_size(1)
            .set_session_expiry_interval(Some(EXPIRY))
            .set_session_store_scope(scope)
            .set_session_store(store);
        Ok(Self {
            options,
            prefix,
            normaliser,
            max_payload,
            inbound: connection::Window::default(),
            receipts: connection::Window::default(),
        })
    }

    /// Run one MQTT 5 connection until failure or cancellation. Supply a
    /// newly commissioned handler on every retry. Drop the whole future to stop.
    /// # Errors
    /// Only unavailability permits a bounded retry. Reconcile lost sessions,
    /// unresolved exchanges, rejected publications and configuration failures.
    pub async fn serve(&mut self, handler: impl Handler) -> Result<(), Failure> {
        connection::run(self, handler, std::future::pending()).await
    }

    /// Honor a planned bench stop between complete exchanges. An in-flight
    /// receipt still needs its PUBACK and manual settlement within the original deadline.
    /// # Errors
    /// Propagates subscription, delivery and checkpoint failures during shutdown.
    #[cfg(feature = "plaintext-bench")]
    pub async fn serve_until(
        &mut self,
        handler: impl Handler,
        stop: impl Future<Output = ()>,
    ) -> Result<(), Failure> {
        connection::run(self, handler, stop).await
    }
}
