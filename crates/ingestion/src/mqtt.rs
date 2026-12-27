//! Host-owned routing for the provisional MQTT gateway and opt-in `CANRover` profile.
pub mod canrover;
mod commissioning;
use crate::InvalidReplay;
pub use commissioning::{
    MqttAuthorization, MqttAuthorizationError, MqttCandidate, MqttCommissioning, MqttDelivery,
    MqttExclusiveGrant,
};
use fleetiq_domain::{AssetId, TenantId};
use fleetiq_telemetry::AcceptedMessageId;
use sha2::{Digest, Sha256};

/// Derive a v1 event identity across channels using exact registered bytes.
///
/// # Errors
/// Rejects an unrepresentable field length or message identifier.
pub fn mqtt_message_id(
    tenant: &TenantId,
    device: &AssetId,
    key: &[u8; 16],
) -> Result<AcceptedMessageId, InvalidReplay> {
    record_id(
        "mqtt.v1.",
        b"fleetiq/mqtt/event/v1\0",
        &[tenant.as_str(), device.as_str()],
        &[key],
    )
    .ok_or(InvalidReplay)
}

// Both v1 profiles length-prefix the registered strings and finish with
// fixed-width fields. Each caller owns its domain and field order.
fn record_id(
    prefix: &str,
    domain: &[u8],
    fields: &[&str],
    suffix: &[&[u8]],
) -> Option<AcceptedMessageId> {
    use std::fmt::Write;

    let mut hash = Sha256::new();
    hash.update(domain);
    for field in fields {
        hash.update(u32::try_from(field.len()).ok()?.to_be_bytes());
        hash.update(field.as_bytes());
    }
    for bytes in suffix {
        hash.update(bytes);
    }
    let mut id = String::from(prefix);
    for byte in hash.finalize() {
        write!(id, "{byte:02x}").ok()?;
    }
    AcceptedMessageId::new(id).ok()
}

/// Unvalidated host inputs for an MQTT gateway binding.
#[derive(Clone, PartialEq, Eq)]
pub struct MqttBindingFields {
    /// Registered device, immutable revision and exact admitted release.
    pub route: crate::ProtocolSessionRoute,
    /// Non-secret broker trust domain label.
    pub broker: String,
    /// Non-secret publisher principal label.
    pub principal: String,
    /// Assigned publisher client identifier.
    pub client_id: String,
    /// Exact generation-qualified uplink which also determines the receipt path.
    pub uplink: String,
    /// Registered issuer of the gateway claim.
    pub authority: fleetiq_domain::ExternalIdentifierAuthority,
    /// Exact registered gateway claim value.
    pub identifier: String,
}

impl std::fmt::Debug for MqttBindingFields {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MqttBinding").finish_non_exhaustive()
    }
}

/// Validated snapshot supplied after fresh authorization and isolated claim
/// validation. Stored bindings never confer authority on a retry.
#[derive(Clone, Debug)]
pub struct MqttBinding(MqttBindingFields);

impl MqttBinding {
    /// Immutable host inputs checked against the gateway profile.
    pub const fn fields(&self) -> &MqttBindingFields {
        &self.0
    }
}

fn token(value: &str, limit: usize) -> bool {
    (1..=limit).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn valid_uplink(topic: &str) -> bool {
    let mut parts = topic.split('/');
    parts.next() == Some("fiq")
        && parts.next() == Some("v1")
        && ["t", "c", "d", "g"].into_iter().all(|label| {
            parts.next() == Some(label) && parts.next().is_some_and(|value| token(value, 16))
        })
        && parts.next() == Some("up")
        && parts.next().is_none()
}

fn valid_label(label: &str) -> bool {
    !label.trim().is_empty() && label.len() <= 1024 && !label.chars().any(char::is_control)
}

impl TryFrom<MqttBindingFields> for MqttBinding {
    type Error = InvalidReplay;

    fn try_from(fields: MqttBindingFields) -> Result<Self, Self::Error> {
        let route = &fields.route.route;
        let release = &fields.route.release;
        if [&fields.broker, &fields.principal, &fields.client_id]
            .iter()
            .any(|label| !valid_label(label))
            || !valid_uplink(&fields.uplink)
            || !token(&fields.identifier, 32)
            || release.tenant_id() != &route.tenant_id
            || route.policy_version != Some(crate::PROTOCOL_ADMISSION_POLICY)
            || !route.selection.as_ref().is_some_and(|s| {
                s.world == crate::ProtocolAdmissionWorld::Identity
                    && &s.package == release.package()
            })
        {
            return Err(InvalidReplay);
        }
        Ok(Self(fields))
    }
}
