//! Single-route deployment snapshot and separately audited broker grant.
use super::{Gateway, Routing, authorization};
use fleetiq_domain::{ExternalIdentifierAuthority, TenantId};
use fleetiq_ingestion::{
    MqttBinding, MqttBindingFields, ProtocolAdmissionWorld, ProtocolChannelId,
    ProtocolRouteSelection, RegisteredIdentityChannel,
    mqtt::{MqttCommissioning, MqttExclusiveGrant},
};
use fleetiq_mqtt::{Config, Failure, Failure::Configuration};
use fleetiq_protocol_sdk::DeviceIdentityClaim;
use fleetiq_telemetry::{ProtocolPackageId, ProtocolPackageRef, ProtocolPackageVersion};
use serde::Deserialize;
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Deployment {
    host: String,
    port: u16,
    ca_file: PathBuf,
    certificate_file: PathBuf,
    private_key_file: PathBuf,
    session_dir: PathBuf,
    broker: String,
    adapter_principal: String,
    adapter_client_id: String,
    retired_uplinks: Vec<String>,
    mapping: Mapping,
    grant: Grant,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    principal: String,
    client_id: String,
    uplink: String,
    tenant_id: String,
    asset_id: String,
    channel_id: String,
    authority: String,
    identifier: String,
    route_revision: u32,
    package_id: String,
    package_version: String,
    digest: String,
    world: String,
    policy_version: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    broker: String,
    principal: String,
    client_id: String,
    uplink: String,
    receipt: String,
    adapter_principal: String,
    adapter_client_id: String,
    active: bool,
}

impl From<Grant> for MqttExclusiveGrant {
    fn from(g: Grant) -> Self {
        Self {
            broker: g.broker,
            principal: g.principal,
            client_id: g.client_id,
            uplink: g.uplink,
            receipt: g.receipt,
            adapter_principal: g.adapter_principal,
            adapter_client_id: g.adapter_client_id,
            active: g.active,
        }
    }
}

fn read(path: &Path) -> Result<Vec<u8>, Failure> {
    const LIMIT: u64 = 65_536;
    if !path.is_absolute() || !path.is_file() {
        return Err(Configuration);
    }
    let file = File::open(path).map_err(|_| Configuration)?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Configuration)?;
    if bytes.is_empty() || bytes.len() as u64 > LIMIT {
        return Err(Configuration);
    }
    Ok(bytes)
}

impl Deployment {
    pub(super) fn load() -> Result<Self, Failure> {
        let path = std::env::var_os("FLEETIQ_MQTT_CONFIG").ok_or(Configuration)?;
        let config: Self =
            serde_json::from_slice(&read(Path::new(&path))?).map_err(|_| Configuration)?;
        if config.host.is_empty()
            || config.host.len() > 253
            || !config
                .host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c))
            || config.port == 0
            || !config.ca_file.is_absolute()
            || !config.certificate_file.is_absolute()
            || !config.private_key_file.is_absolute()
            || !config.session_dir.is_absolute()
            || config.adapter_client_id != config.grant.adapter_client_id
            || config.adapter_principal != config.grant.adapter_principal
            || config.broker != config.grant.broker
            || !config.grant.active
        {
            return Err(Configuration);
        }
        Ok(config)
    }

    pub(super) async fn commission(self, routing: Routing) -> Result<(Config, Gateway), Failure> {
        let binding = self.mapping.resolve(self.broker.clone(), &routing).await?;
        let mut registry = MqttCommissioning::new(self.broker.clone(), self.retired_uplinks)
            .map_err(authorization)?;
        let route = &binding.fields().route.route;
        let tenant = route.tenant_id.clone();
        let channel = route.channel_id.clone();
        let config = Config {
            host: self.host,
            port: self.port,
            client_id: self.adapter_client_id.clone(),
            uplink: binding.fields().uplink.clone(),
            ca: read(&self.ca_file)?,
            certificate: read(&self.certificate_file)?,
            private_key: read(&self.private_key_file)?,
            session_dir: self.session_dir,
        };
        registry
            .commission(&routing, vec![binding.clone()], vec![self.grant.into()])
            .await
            .map_err(authorization)?;
        Ok((
            config,
            Gateway {
                binding,
                routing,
                registry,
                tenant,
                channel,
                broker: self.broker,
                principal: self.adapter_principal,
                client_id: self.adapter_client_id,
            },
        ))
    }
}

impl Mapping {
    async fn resolve(self, broker: String, routing: &Routing) -> Result<MqttBinding, Failure> {
        let authority =
            ExternalIdentifierAuthority::new(self.authority).map_err(|_| Configuration)?;
        let channel = RegisteredIdentityChannel {
            tenant_id: TenantId::new(self.tenant_id).map_err(|_| Configuration)?,
            channel_id: ProtocolChannelId::new(self.channel_id).map_err(|_| Configuration)?,
            authority: Some(authority.clone()),
            selection: ProtocolRouteSelection {
                package: ProtocolPackageRef::new(
                    ProtocolPackageId::new(self.package_id).map_err(|_| Configuration)?,
                    ProtocolPackageVersion::new(self.package_version).map_err(|_| Configuration)?,
                ),
                world: ProtocolAdmissionWorld::Identity,
            },
        };
        let claim = DeviceIdentityClaim::new("gateway".into(), self.identifier.clone())
            .map_err(|_| Configuration)?;
        let session = routing
            .resolve(channel, claim)
            .await
            .map_err(|_| Failure::Unavailable)?
            .ok_or(Failure::Rejected)?;
        let snapshot = session.snapshot();
        if self.world != "identity-v1"
            || snapshot.route.policy_version != Some(self.policy_version)
            || snapshot.route.device_asset_id.as_str() != self.asset_id
            || snapshot.route.revision.get() != self.route_revision
            || crate::hex::encode(snapshot.release.artifact_digest().as_bytes()) != self.digest
        {
            return Err(Failure::Rejected);
        }
        MqttBinding::try_from(MqttBindingFields {
            route: snapshot.clone(),
            broker,
            principal: self.principal,
            client_id: self.client_id,
            uplink: self.uplink,
            authority,
            identifier: self.identifier,
        })
        .map_err(|_| Configuration)
    }
}
