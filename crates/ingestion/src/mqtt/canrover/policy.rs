//! Exact FMS v1 topic rights for a dedicated synthetic broker.
use super::super::valid_label;
use crate::{ProtocolChannelId, ProtocolSessionRoute};
use fleetiq_domain::{ExternalIdentifierAuthority, TenantId};
use std::{collections::BTreeSet, fmt};

/// Unchecked configuration for one principal and its fixed client ID.
#[derive(Clone, Eq, PartialEq)]
pub struct Peer {
    /// Broker principal label, never a secret.
    pub principal: String,
    /// Fixed CONNECT identity. The device uses its registered DID.
    pub client_id: String,
}

/// One direction of authority, including restored sessions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    /// Sole writer.
    Publish,
    /// Exact subscription and delivery.
    Receive,
}

/// Effective right reported independently by the broker administrator.
#[derive(Clone, Eq, PartialEq)]
pub struct Grant {
    /// Authenticated owner.
    pub peer: Peer,
    /// Direction checked separately for each channel.
    pub access: Access,
    /// Complete original topic.
    pub topic: String,
}

/// Complete exclusive rights for the isolated pilot. Omit revoked rights.
/// Never build this evidence from the host's expected mapping.
#[derive(Clone)]
pub struct BrokerPolicy {
    /// Verified trust domain.
    pub broker: String,
    /// Effective grants under default denial and fixed client ownership.
    pub grants: Vec<Grant>,
}

/// Independently enabled normaliser publications.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Norm {
    /// Decoded revision.
    Telemetry,
    /// Equipment alarm.
    Alarm,
    /// Data event.
    Event,
}

impl Norm {
    pub(super) const fn suffix(self) -> &'static str {
        match self {
            Self::Telemetry => "tlm",
            Self::Alarm => "alm",
            Self::Event => "evt",
        }
    }
}

/// Unvalidated host inputs, checked together by [`super::Commissioning::commission`].
/// The organisation is a topic segment only.
/// Tenant and admitted content come from the pinned platform route.
#[derive(Clone, Eq, PartialEq)]
pub struct Mapping {
    /// Commissioned FMS organisation.
    pub org: String,
    /// Sole publisher and receipt reader.
    pub device: Peer,
    /// Sole subscriber and receipt writer.
    pub normaliser: Peer,
    /// Host-configured issuer of the registered `CANRover` DID.
    pub authority: ExternalIdentifierAuthority,
    /// Exact device, revision, admission and release.
    pub route: ProtocolSessionRoute,
    /// Optional output rights. An empty list grants none.
    pub norm: BTreeSet<Norm>,
}

/// Local authenticated subscriber context. Forwarded PUBLISH packets
/// cannot attest to the publisher's identity.
#[derive(Clone, Copy)]
pub struct Subscriber<'a> {
    /// Verified broker trust domain.
    pub broker: &'a str,
    /// Connected host identity.
    pub peer: &'a Peer,
    /// Configured tenant.
    pub tenant: &'a TenantId,
    /// Configured ingestion channel.
    pub channel: &'a ProtocolChannelId,
}

/// Original metadata observed by the trusted transport.
#[derive(Clone, Copy)]
pub struct Publication<'a> {
    /// Exact topic, never a publisher-specified reply address.
    pub topic: &'a str,
    /// Delivered quality of service.
    pub qos: u8,
    /// Original retain flag, preserved by the subscriber.
    pub retained: bool,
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
redacted!(
    Peer,
    Grant,
    BrokerPolicy,
    Mapping,
    Subscriber<'_>,
    Publication<'_>
);

const INPUTS: [&str; 8] = [
    "status", "meta", "tlm/live", "tlm/hist", "evt", "alm", "diag", "recover",
];

pub(super) fn valid_did(did: &str) -> bool {
    (3..=32).contains(&did.len())
        && !did.starts_with('-')
        && did
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
}

impl Mapping {
    pub(super) fn prefix(&self) -> String {
        format!("fms/v1/{}/dev/{}/", self.org, self.device.client_id)
    }

    pub(super) fn norm_topic(&self, output: Norm) -> String {
        format!(
            "fms/v1/{}/norm/{}/{}",
            self.org,
            self.device.client_id,
            output.suffix()
        )
    }

    pub(super) fn matches(&self, subscriber: Subscriber<'_>, policy: &BrokerPolicy) -> bool {
        let route = &self.route.route;
        if subscriber.peer != &self.normaliser
            || subscriber.tenant != &route.tenant_id
            || subscriber.channel != &route.channel_id
            || subscriber.broker != policy.broker
            || !valid_did(&self.device.client_id)
            || !(2..=16).contains(&self.org.len())
            || !self
                .org
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || self.device.principal == self.normaliser.principal
            || self.device.client_id == self.normaliser.client_id
            || !valid_label(&self.device.principal)
            || !valid_label(&self.normaliser.principal)
            || !valid_label(&self.normaliser.client_id)
            || policy.grants.len() != 2 * (INPUTS.len() + 1) + self.norm.len()
        {
            return false;
        }
        let has = |peer: &Peer, access, topic: &str| {
            policy
                .grants
                .iter()
                .any(|g| &g.peer == peer && g.access == access && g.topic == topic)
        };
        // Exact cardinality plus distinct required rights excludes duplicates,
        // wildcard grants, other writers/readers and command channels.
        let prefix = self.prefix();
        let pair = |suffix: &str, writer, reader| {
            let topic = format!("{prefix}{suffix}");
            has(writer, Access::Publish, &topic) && has(reader, Access::Receive, &topic)
        };
        pair("ack", &self.normaliser, &self.device)
            && INPUTS
                .iter()
                .all(|suffix| pair(suffix, &self.device, &self.normaliser))
            && self
                .norm
                .iter()
                .all(|output| has(&self.normaliser, Access::Publish, &self.norm_topic(*output)))
    }

    pub(super) fn accepts(&self, publication: Publication<'_>) -> bool {
        let Some(suffix) = publication.topic.strip_prefix(&self.prefix()) else {
            return false;
        };
        INPUTS.contains(&suffix)
            && publication.retained == matches!(suffix, "status" | "meta")
            && (publication.qos == 1 || (publication.qos == 0 && suffix == "tlm/live"))
    }
}
