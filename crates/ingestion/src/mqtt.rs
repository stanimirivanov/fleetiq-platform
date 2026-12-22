//! Host-assigned identity for the MQTT gateway profile.
use crate::InvalidReplay;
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
    let mut hash = Sha256::new();
    hash.update(b"fleetiq/mqtt/event/v1\0");
    for field in [tenant.as_str(), device.as_str()] {
        hash.update(
            u32::try_from(field.len())
                .map_err(|_| InvalidReplay)?
                .to_be_bytes(),
        );
        hash.update(field.as_bytes());
    }
    hash.update(key);
    let mut id = String::from("mqtt.v1.");
    for byte in hash.finalize() {
        use std::fmt::Write;
        write!(id, "{byte:02x}").map_err(|_| InvalidReplay)?;
    }
    AcceptedMessageId::new(id).map_err(|_| InvalidReplay)
}

/// Snapshot supplied by the trusted host after fresh authorization and isolated
/// claim validation. A stored binding never confers authority on a retry.
#[derive(Clone)]
pub struct MqttBinding {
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

impl std::fmt::Debug for MqttBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MqttBinding").finish_non_exhaustive()
    }
}
