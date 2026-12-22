use super::{MqttBinding, valid_label, valid_uplink};
use crate::{ProtocolRoutingRepository, ProtocolRoutingService, RegisteredIdentityChannel};
use fleetiq_protocol_sdk::DeviceIdentityClaim;
use std::{
    collections::{HashMap, HashSet},
    fmt,
    sync::Arc,
};

use MqttAuthorizationError::{Denied, Unavailable};

/// Redacted host decision. Neither outcome permits a receipt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MqttAuthorizationError {
    /// Missing, stale or invalid authorization evidence.
    Denied,
    /// Route lookup failed. Withhold subscriber ACK, close and resume.
    Unavailable,
}

impl fmt::Display for MqttAuthorizationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Denied => "MQTT authorization denied",
            Unavailable => "MQTT authorization unavailable",
        })
    }
}
impl std::error::Error for MqttAuthorizationError {}

/// Independent broker administrator evidence of effective, exclusive rights.
/// Supply all grants for the trust domain, including restored sessions. Never
/// infer these from mapping entries, publisher properties or payloads.
#[derive(Clone, Eq, PartialEq)]
pub struct MqttExclusiveGrant {
    /// Authenticated broker trust domain.
    pub broker: String,
    /// Sole writer of the uplink and sole reader of the receipt.
    pub principal: String,
    /// CONNECT identity fixed to that writer.
    pub client_id: String,
    /// Exact permitted publish destination.
    pub uplink: String,
    /// Exact permitted receipt subscription and delivery.
    pub receipt: String,
    /// Sole uplink reader and receipt writer.
    pub adapter_principal: String,
    /// CONNECT identity fixed to that adapter.
    pub adapter_client_id: String,
    /// Both credentials and their exclusive restrictions are currently active.
    pub active: bool,
}

impl fmt::Debug for MqttExclusiveGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MqttExclusiveGrant").finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct Entry {
    binding: MqttBinding,
    grant: MqttExclusiveGrant,
}

impl Entry {
    async fn check<R: ProtocolRoutingRepository>(
        &self,
        routing: &ProtocolRoutingService<R>,
    ) -> Result<(), MqttAuthorizationError> {
        let fields = self.binding.fields();
        let route = &fields.route.route;
        let channel = RegisteredIdentityChannel {
            tenant_id: route.tenant_id.clone(),
            channel_id: route.channel_id.clone(),
            authority: Some(fields.authority.clone()),
            selection: route.selection.clone().ok_or(Denied)?,
        };
        let claim = DeviceIdentityClaim::new("gateway".into(), fields.identifier.clone())
            .map_err(|_| Denied)?;
        let current = routing
            .resolve(channel, claim)
            .await
            .map_err(|_| Unavailable)?
            .ok_or(Denied)?;
        if current.snapshot() != &fields.route {
            return Err(Denied);
        }
        Ok(())
    }
}

/// Single trusted owner of one broker's read-only deployment snapshot.
/// Registration, admission and route activation remain separate protected
/// operations. Never retain management grants in this registry.
pub struct MqttCommissioning {
    broker: String,
    retired: HashSet<String>,
    active: HashMap<String, Arc<Entry>>,
    // Inactive comparison evidence only. These topics remain in retired.
    suspended: HashMap<String, Arc<Entry>>,
}

impl fmt::Debug for MqttCommissioning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MqttCommissioning").finish_non_exhaustive()
    }
}

impl MqttCommissioning {
    /// Start disabled with the broker's complete audited retirement history.
    /// The deployment must preserve that history across process restarts.
    /// # Errors
    /// Denies malformed configuration.
    pub fn new(
        broker: String,
        retired_uplinks: Vec<String>,
    ) -> Result<Self, MqttAuthorizationError> {
        if !valid_label(&broker) || retired_uplinks.iter().any(|topic| !valid_uplink(topic)) {
            return Err(Denied);
        }
        Ok(Self {
            broker,
            retired: retired_uplinks.into_iter().collect(),
            active: HashMap::new(),
            suspended: HashMap::new(),
        })
    }

    /// Disable every path. Fence publishers externally before taking exclusive
    /// access and persist the retired paths before restarting the host.
    pub fn revoke(&mut self) {
        self.suspended.clear();
        self.retired
            .extend(self.active.drain().map(|(topic, _)| topic));
    }

    /// Install one complete deployment and independently audited broker snapshot.
    /// A failed or cancelled refresh leaves the registry disabled.
    /// # Errors
    /// Rejects missing or divergent evidence and ineligible registered routes.
    /// Reports unavailable when route lookup fails.
    pub async fn commission<R: ProtocolRoutingRepository>(
        &mut self,
        routing: &ProtocolRoutingService<R>,
        mappings: Vec<MqttBinding>,
        evidence: Vec<MqttExclusiveGrant>,
    ) -> Result<(), MqttAuthorizationError> {
        let previous = if self.active.is_empty() {
            std::mem::take(&mut self.suspended)
        } else {
            std::mem::take(&mut self.active)
        };
        self.retired.extend(previous.keys().cloned());
        if mappings.is_empty() || mappings.len() != evidence.len() {
            return Err(Denied);
        }
        // The v1 pilot has one gateway and one dedicated adapter per tenant/channel.
        // Check the whole domain before filtering to any subscriber's view.
        let mut principals = HashSet::new();
        let mut clients = HashSet::new();
        let mut channels = HashSet::new();
        for grant in &evidence {
            if !valid_label(&grant.adapter_principal)
                || !valid_label(&grant.adapter_client_id)
                || !principals.insert(&grant.principal)
                || !principals.insert(&grant.adapter_principal)
                || !clients.insert(&grant.client_id)
                || !clients.insert(&grant.adapter_client_id)
            {
                return Err(Denied);
            }
        }
        for mapping in &mappings {
            let route = &mapping.fields().route.route;
            if !channels.insert((route.tenant_id.as_str(), route.channel_id.as_str())) {
                return Err(Denied);
            }
        }
        let mut grants: HashMap<_, _> = evidence
            .into_iter()
            .map(|g| (g.uplink.clone(), g))
            .collect();
        let mut next = HashMap::new();
        for binding in mappings {
            let fields = binding.fields();
            let topic = fields.uplink.clone();
            let grant = grants.remove(&topic).ok_or(Denied)?;
            if !grant.active
                || fields.broker != self.broker
                || grant.broker != self.broker
                || grant.principal != fields.principal
                || grant.client_id != fields.client_id
                || grant.receipt != format!("{}/receipt", topic.strip_suffix("/up").ok_or(Denied)?)
                || (self.retired.contains(&topic)
                    && !previous
                        .get(&topic)
                        .is_some_and(|old| old.binding.fields() == fields && old.grant == grant))
            {
                return Err(Denied);
            }
            let entry = Entry { binding, grant };
            next.insert(topic, Arc::new(entry));
        }
        for entry in next.values() {
            if let Err(error) = entry.check(routing).await {
                // Existing topics already passed exact binding and grant equality.
                // Preserve retry evidence only for an unchanged deployment.
                if error == Unavailable
                    && previous.len() == next.len()
                    && previous.keys().all(|topic| next.contains_key(topic))
                {
                    self.suspended = previous;
                }
                return Err(error);
            }
        }
        self.retired.retain(|topic| !next.contains_key(topic));
        self.active = next;
        Ok(())
    }
}

/// Live broker connection scope and PUBLISH metadata from the trusted adapter.
/// Never fill the connection scope from publisher properties.
#[derive(Clone, Copy)]
pub struct MqttDelivery<'a> {
    /// Authenticated broker trust domain.
    pub broker: &'a str,
    /// Local authenticated adapter identity.
    pub adapter_principal: &'a str,
    /// Current adapter session's fixed client ID.
    pub adapter_client_id: &'a str,
    /// Tenant configured on the adapter.
    pub tenant: &'a fleetiq_domain::TenantId,
    /// Channel configured on the adapter.
    pub channel: &'a crate::ProtocolChannelId,
    /// Full original topic, without decoding or alias substitution.
    pub topic: &'a str,
    /// Delivered quality of service.
    pub qos: u8,
    /// Retained publications are prohibited.
    pub retained: bool,
    /// True for any property, including aliases, response topics and user hints.
    pub has_properties: bool,
}

impl fmt::Debug for MqttDelivery<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MqttDelivery").finish_non_exhaustive()
    }
}

/// Decoder selection for one delivery. Carries no permission to commit or reply.
#[derive(Debug)]
pub struct MqttCandidate(Arc<Entry>);

impl MqttCandidate {
    /// Pinned release and expected identifier for isolated proposal validation.
    pub fn binding(&self) -> &MqttBinding {
        &self.0.binding
    }
}

/// Borrowed binding fence for one bounded operation. Keep this borrow through
/// the operation. Cloned binding data alone never conveys authorization.
/// Durable confirmation and connection epoch fencing remain host obligations.
#[derive(Debug)]
pub struct MqttAuthorization<'a>(&'a Entry);

impl MqttAuthorization<'_> {
    /// Expected immutable origin for the transactional acceptance check.
    pub const fn binding(&self) -> &MqttBinding {
        &self.0.binding
    }

    /// The only permitted receipt path, checked against the exact uplink.
    pub fn receipt_topic(&self) -> &str {
        &self.0.grant.receipt
    }
}

impl MqttCommissioning {
    /// Select a decoder only under the current broker, adapter and route scope.
    /// # Errors
    /// Denies unsupported metadata or any missing, stale or foreign evidence.
    /// Reports unavailable when route lookup fails.
    pub async fn resolve<R: ProtocolRoutingRepository>(
        &self,
        routing: &ProtocolRoutingService<R>,
        delivery: MqttDelivery<'_>,
    ) -> Result<MqttCandidate, MqttAuthorizationError> {
        let entry = self.active.get(delivery.topic).ok_or(Denied)?;
        let route = &entry.binding.fields().route.route;
        if delivery.broker != self.broker
            || delivery.adapter_principal != entry.grant.adapter_principal
            || delivery.adapter_client_id != entry.grant.adapter_client_id
            || delivery.tenant != &route.tenant_id
            || delivery.channel != &route.channel_id
            || delivery.qos != 1
            || delivery.retained
            || delivery.has_properties
        {
            return Err(Denied);
        }
        entry.check(routing).await?;
        Ok(MqttCandidate(Arc::clone(entry)))
    }

    /// Recheck the isolated, host-validated claim before acceptance and again
    /// immediately before each live effect, including on an exact retry.
    /// # Errors
    /// Denies stale candidates, changed eligibility or mismatched claims.
    /// Reports unavailable when route lookup fails.
    pub async fn authorize<R: ProtocolRoutingRepository>(
        &self,
        routing: &ProtocolRoutingService<R>,
        candidate: &MqttCandidate,
        claim: &DeviceIdentityClaim,
    ) -> Result<MqttAuthorization<'_>, MqttAuthorizationError> {
        let fields = candidate.binding().fields();
        let entry = self.active.get(&fields.uplink).ok_or(Denied)?;
        // Allocation identity also fences a reload of byte-identical settings.
        if !Arc::ptr_eq(entry, &candidate.0)
            || claim.kind() != "gateway"
            || claim.value() != fields.identifier
        {
            return Err(Denied);
        }
        entry.check(routing).await?;
        Ok(MqttAuthorization(entry))
    }
}
