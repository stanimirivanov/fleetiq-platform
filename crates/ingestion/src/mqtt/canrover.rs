//! Opt-in `CANRover` FMS v1 host authority. No socket, payload parsing or
//! persistence decisions belong to this guard.
mod policy;
pub use policy::{Access, BrokerPolicy, Grant, Mapping, Norm, Peer, Publication, Subscriber};

use super::{MqttAuthorizationError, valid_label};
use crate::{
    PinnedProtocolSession, ProtocolRoutingRepository, ProtocolRoutingService,
    RegisteredIdentityChannel,
};
use MqttAuthorizationError::{Denied, Unavailable};
use fleetiq_protocol_sdk::DeviceIdentityClaim;
use std::{collections::HashSet, fmt, sync::Arc};

struct Entry {
    mapping: Mapping,
    pin: PinnedProtocolSession,
}

/// Local subscriber epoch. Keep this with the original connection's callbacks.
pub struct Session(Arc<Entry>);

/// One authorized input for decoder selection only.
pub struct Candidate {
    entry: Arc<Entry>,
    topic: String,
    response: Response,
}

#[derive(PartialEq, Eq)]
enum Response {
    None,
    BrokerOnly,
    ReceiptEligible,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

impl fmt::Debug for Candidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Candidate").finish_non_exhaustive()
    }
}

impl Candidate {
    /// Permanently remove application receipt rights from this delivery.
    /// A broker-only disposition must still commit under the original fence.
    #[must_use]
    pub fn without_receipt(mut self) -> Self {
        if self.response == Response::ReceiptEligible {
            self.response = Response::BrokerOnly;
        }
        self
    }

    /// Original delivery quality, even after relinquishing receipt rights.
    pub fn qos(&self) -> u8 {
        match self.response {
            Response::None => 0,
            Response::BrokerOnly | Response::ReceiptEligible => 1,
        }
    }

    /// Exact authorized delivery topic, independent of payload claims.
    pub fn topic(&self) -> &str {
        &self.topic
    }

    /// Original assignment. Cloning the mapping grants no authority.
    pub fn mapping(&self) -> &Mapping {
        &self.entry.mapping
    }
}

/// Single trusted owner of one synthetic device on a private broker.
pub struct Commissioning {
    assignment: Arc<()>,
    broker: String,
    retired: HashSet<String>,
    state: State,
}

enum State {
    Disabled,
    Disconnected(Arc<Entry>),
    Active(Arc<Entry>),
}

impl fmt::Debug for Commissioning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Commissioning").finish_non_exhaustive()
    }
}

impl Commissioning {
    /// Start disabled with the broker's complete durable DID retirement list.
    /// # Errors
    /// Denies malformed configuration.
    pub fn new(broker: String, retired: Vec<String>) -> Result<Self, MqttAuthorizationError> {
        if !valid_label(&broker) || !retired.iter().all(|did| policy::valid_did(did)) {
            return Err(Denied);
        }
        Ok(Self {
            broker,
            retired: retired.into_iter().collect(),
            state: State::Disabled,
            assignment: Arc::new(()),
        })
    }

    /// Immediately fence callbacks and pending effects. A fresh commission
    /// with the same assignment may resume the broker's durable session.
    pub fn disconnect(&mut self) {
        if let State::Active(entry) = &self.state {
            self.state = State::Disconnected(Arc::clone(entry));
        }
    }

    /// Retire the device topics. Fence the broker first and persist retirement
    /// before any restart. No later assignment may inherit this DID.
    pub fn revoke(&mut self) {
        self.assignment = Arc::new(());
        if let State::Active(old) | State::Disconnected(old) = &self.state {
            self.retired.insert(old.mapping.device.client_id.clone());
        }
        self.state = State::Disabled;
    }

    fn current(&self, expected: &Arc<Entry>) -> Result<&Entry, MqttAuthorizationError> {
        match &self.state {
            State::Active(active) if Arc::ptr_eq(active, expected) => Ok(active),
            _ => Err(Denied),
        }
    }

    async fn recheck<R: ProtocolRoutingRepository>(
        &mut self,
        routing: &ProtocolRoutingService<R>,
        expected: &Arc<Entry>,
    ) -> Result<(), MqttAuthorizationError> {
        let entry = self.current(expected)?;
        match routing.revalidate(&entry.pin).await {
            Ok(true) => Ok(()),
            Ok(false) => {
                self.revoke();
                Err(Denied)
            }
            Err(_) => {
                self.disconnect();
                Err(Unavailable)
            }
        }
    }

    /// Check the full effective broker policy and independently resolve the
    /// commissioned DID using the trusted issuer, tenant, channel and release.
    /// # Errors
    /// Missing or divergent authority denies access. Storage errors fail closed.
    pub async fn commission<R: ProtocolRoutingRepository>(
        &mut self,
        routing: &ProtocolRoutingService<R>,
        mapping: Mapping,
        policy: &BrokerPolicy,
        subscriber: Subscriber<'_>,
    ) -> Result<Session, MqttAuthorizationError> {
        // FMS has no generation on the wire. Fence before the first await,
        // including on cancellation. Only unchanged ownership may resume.
        self.disconnect();
        if matches!(&self.state, State::Disconnected(old) if old.mapping != mapping) {
            self.revoke();
        }
        if self.broker != subscriber.broker
            || self.retired.contains(&mapping.device.client_id)
            || !mapping.matches(subscriber, policy)
        {
            self.revoke();
            return Err(Denied);
        }
        let route = &mapping.route.route;
        let channel = RegisteredIdentityChannel {
            tenant_id: route.tenant_id.clone(),
            channel_id: route.channel_id.clone(),
            authority: Some(mapping.authority.clone()),
            selection: route.selection.clone().ok_or(Denied)?,
        };
        let claim = DeviceIdentityClaim::new("canrover".into(), mapping.device.client_id.clone())
            .map_err(|_| Denied)?;
        let Some(pin) = routing
            .resolve(channel, claim)
            .await
            .map_err(|_| Unavailable)?
            .filter(|pin| pin.snapshot() == &mapping.route)
        else {
            self.revoke();
            return Err(Denied);
        };
        let entry = Arc::new(Entry { mapping, pin });
        self.state = State::Active(Arc::clone(&entry));
        Ok(Session(entry))
    }

    /// Resolve the original topic on the issuing connection only.
    /// # Errors
    /// Denies foreign deliveries, stale sessions and unavailable authority.
    pub async fn resolve<R: ProtocolRoutingRepository>(
        &mut self,
        routing: &ProtocolRoutingService<R>,
        session: &Session,
        publication: Publication<'_>,
    ) -> Result<Candidate, MqttAuthorizationError> {
        if !self.current(&session.0)?.mapping.accepts(publication) {
            return Err(Denied);
        }
        self.recheck(routing, &session.0).await?;
        Ok(Candidate {
            entry: Arc::clone(&session.0),
            topic: publication.topic.to_owned(),
            response: match (publication.qos, publication.retained) {
                (0, _) => Response::None,
                (_, true) => Response::BrokerOnly,
                _ => Response::ReceiptEligible,
            },
        })
    }
}

/// Live broker fence, issued only to the transaction handling this delivery.
#[derive(Debug)]
pub struct CommitAuthority<'a>(&'a Candidate);

impl CommitAuthority<'_> {
    /// Original trusted scope for rechecking admission after locking the head.
    pub fn registration(&self) -> (&RegisteredIdentityChannel, &DeviceIdentityClaim) {
        self.0.entry.pin.registration()
    }

    /// Exact expected ownership and admitted release for the database check.
    pub fn mapping(&self) -> &Mapping {
        self.0.mapping()
    }
}

/// The trusted store must compare the complete pinned route under lock and
/// commit only the staged work for this input. Drop before commit must roll
/// back. Cancellation during commit leaves an uncertain outcome. Withhold
/// live effects and confirm the exact work on a newly authorized retry.
pub trait RouteCommit: Send {
    /// # Errors
    /// Deny stale authority. Report unavailable on failed or uncertain commit.
    fn commit(
        self,
        authority: CommitAuthority<'_>,
    ) -> impl Future<Output = Result<(), MqttAuthorizationError>> + Send;
}

/// Original input after a confirmed transaction. Carries no live authority
/// or statement about the application's disposition of the payload.
#[derive(Debug)]
pub struct Committed(Candidate);

/// One requested live operation. Each requires a separate current check.
#[derive(Debug, Clone, Copy)]
pub enum Effect {
    /// Publish an independently eligible application receipt.
    Receipt,
    /// Settle the inbound `QoS` 1 transfer.
    Settle,
    /// Publish one separately granted output.
    Publish(Norm),
}

/// Keep the commission borrowed through the single bounded operation.
/// Never cache a destination or use a permit on another connection.
pub struct Permit<'a> {
    _entry: &'a Entry,
    topic: String,
}

impl fmt::Debug for Permit<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Permit").finish_non_exhaustive()
    }
}

impl Permit<'_> {
    /// Exact publication destination or original input for settlement.
    pub fn topic(&self) -> &str {
        &self.topic
    }
}

impl Commissioning {
    /// Recheck the broker epoch and consume the transaction. An optional
    /// payload DID can only veto an existing assignment.
    /// # Errors
    /// Denies stale authority and conflicting claims. On uncertainty, withhold
    /// all effects until a freshly authorized retry confirms the outcome.
    pub async fn commit(
        &mut self,
        candidate: Candidate,
        claimed_did: Option<&str>,
        transaction: impl RouteCommit,
    ) -> Result<Committed, MqttAuthorizationError> {
        self.current(&candidate.entry)?;
        if claimed_did.is_some_and(|did| did != candidate.mapping().device.client_id) {
            return Err(Denied);
        }
        if let Err(error) = transaction.commit(CommitAuthority(&candidate)).await {
            match error {
                Denied => self.revoke(),
                Unavailable => self.disconnect(),
            }
            return Err(error);
        }
        Ok(Committed(candidate))
    }

    /// Check the current database snapshot immediately before a live effect.
    /// Only the trusted handler knows which committed outcomes merit receipts.
    /// # Errors
    /// Rejects missing action rights, stale authority or repository failure.
    pub async fn authorize<R: ProtocolRoutingRepository>(
        &mut self,
        routing: &ProtocolRoutingService<R>,
        committed: &Committed,
        effect: Effect,
    ) -> Result<Permit<'_>, MqttAuthorizationError> {
        let candidate = &committed.0;
        self.recheck(routing, &candidate.entry).await?;
        let entry = self.current(&candidate.entry)?;
        let topic = match effect {
            Effect::Receipt if candidate.response == Response::ReceiptEligible => {
                format!("{}ack", entry.mapping.prefix())
            }
            Effect::Settle if candidate.response != Response::None => candidate.topic.clone(),
            Effect::Publish(output) if entry.mapping.norm.contains(&output) => {
                entry.mapping.norm_topic(output)
            }
            _ => return Err(Denied),
        };
        Ok(Permit {
            _entry: entry,
            topic,
        })
    }
}

/// Caller-assigned v1 identity for an authorized boot on ring E. A changed
/// publication time, route revision or arrival must still compete for this ID.
///
/// # Errors
/// Rejects unrepresentable field lengths or message identifiers.
pub fn boot_message_id(
    tenant: &fleetiq_domain::TenantId,
    device: &fleetiq_domain::AssetId,
    org: &str,
    did: &str,
    boot: std::num::NonZeroU32,
    sequence: u32,
) -> Result<fleetiq_telemetry::AcceptedMessageId, MqttAuthorizationError> {
    Ring::Event.message_id(tenant, device, org, did, boot, sequence)
}

/// Independent original sequence spaces. Recovery does not create a third one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ring {
    /// Events and device alarms.
    Event,
    /// Telemetry and diagnostics.
    Telemetry,
}

impl Ring {
    /// Pinned lowercase tag shared by receipts and the database key.
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Event => "e",
            Self::Telemetry => "t",
        }
    }

    /// The tenant-scoped v1 key, independent of delivery topic and wrapper.
    /// # Errors
    /// Rejects unrepresentable field lengths or message identifiers.
    pub fn message_id(
        self,
        tenant: &fleetiq_domain::TenantId,
        device: &fleetiq_domain::AssetId,
        org: &str,
        did: &str,
        boot: std::num::NonZeroU32,
        sequence: u32,
    ) -> Result<fleetiq_telemetry::AcceptedMessageId, MqttAuthorizationError> {
        super::record_id(
            "canrover.v1.",
            b"fleetiq/canrover/record/v1\0",
            &[tenant.as_str(), device.as_str(), org, did],
            &[
                self.tag().as_bytes(),
                &boot.get().to_be_bytes(),
                &sequence.to_be_bytes(),
            ],
        )
        .ok_or(Denied)
    }
}

/// Read-only assignment for the trusted normaliser. Holds no live effect
/// authority. Survives adapter disconnect, expires on retirement or owner drop.
pub struct StateScope {
    entry: Arc<Entry>,
    broker: String,
    assignment: std::sync::Weak<()>,
}

impl fmt::Debug for StateScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StateScope").finish_non_exhaustive()
    }
}

impl Commissioning {
    /// Bind an observer to the exact authenticated assignment.
    /// # Errors
    /// Denies a foreign or disconnected session.
    pub fn state_scope(&self, session: &Session) -> Result<StateScope, MqttAuthorizationError> {
        self.current(&session.0)?;
        Ok(StateScope {
            entry: Arc::clone(&session.0),
            broker: self.broker.clone(),
            assignment: Arc::downgrade(&self.assignment),
        })
    }
}

impl StateScope {
    /// Require current, independently audited grants before reading the view.
    /// The store must also verify the original pin on its read snapshot.
    /// # Errors
    /// Denies changed rights or retirement.
    pub fn authorize(&self, policy: &BrokerPolicy) -> Result<&Mapping, MqttAuthorizationError> {
        let mapping = &self.entry.mapping;
        let subscriber = Subscriber {
            broker: &self.broker,
            peer: &mapping.normaliser,
            tenant: &mapping.route.route.tenant_id,
            channel: &mapping.route.route.channel_id,
        };
        if self.assignment.upgrade().is_none() || !mapping.matches(subscriber, policy) {
            return Err(Denied);
        }
        Ok(mapping)
    }

    /// Original lookup for revalidation on a consistent database snapshot.
    pub fn registration(&self) -> (&RegisteredIdentityChannel, &DeviceIdentityClaim) {
        self.entry.pin.registration()
    }
}

/// Authority for one adapter operation, borrowed from the live owner.
/// Cannot be retained across disconnect or used for settlement.
pub struct AdapterPermit<'a>(&'a Entry);

impl Commissioning {
    /// Borrow the active connection for one adapter operation.
    /// # Errors
    /// Denies a foreign, disconnected or superseded session.
    pub fn adapter_permit(
        &self,
        session: &Session,
    ) -> Result<AdapterPermit<'_>, MqttAuthorizationError> {
        self.current(&session.0).map(AdapterPermit)
    }
}

impl AdapterPermit<'_> {
    /// Exact preflight assignment.
    pub fn mapping(&self) -> &Mapping {
        &self.0.mapping
    }

    /// Recheck the original pin under lock before each operation.
    pub fn registration(&self) -> (&RegisteredIdentityChannel, &DeviceIdentityClaim) {
        self.0.pin.registration()
    }

    /// Resolve a separately commissioned output for a committed outbox row.
    /// The caller must recheck the route and adapter generation under lock
    /// before sending, then keep this permit through broker acknowledgement.
    /// # Errors
    /// Denies any output missing from the exact policy for this session.
    pub fn output_topic(&self, output: Norm) -> Result<String, MqttAuthorizationError> {
        let mapping = self.mapping();
        if !mapping.norm.contains(&output) {
            return Err(Denied);
        }
        Ok(mapping.norm_topic(output))
    }
}

impl fmt::Debug for AdapterPermit<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdapterPermit").finish_non_exhaustive()
    }
}
