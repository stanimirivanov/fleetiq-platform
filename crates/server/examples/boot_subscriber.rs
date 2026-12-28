//! `CANRover` subscriber for the private MQTT drills with a disposable broker and database.
use fleetiq_domain::{ExternalIdentifierAuthority, TenantId};
use fleetiq_ingestion::{
    ProtocolAdmissionWorld, ProtocolChannelId, ProtocolRouteSelection, ProtocolRoutingRepository,
    RegisteredIdentityChannel,
    mqtt::canrover::{Access, BrokerPolicy, Grant, Mapping, Norm, Peer, Subscriber},
};
use fleetiq_mqtt::{
    Failure,
    canrover::{Config, Delivery},
};
use fleetiq_postgres::PostgresProtocolRoutingRepository;
use fleetiq_protocol_sdk::DeviceIdentityClaim;
use fleetiq_server::CanroverSubscriber;
use fleetiq_telemetry::{ProtocolPackageId, ProtocolPackageRef, ProtocolPackageVersion};
use sqlx::{
    PgConnection,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use std::{env, error::Error, fs, net::Ipv4Addr, process::ExitCode, time::Duration};

const DEVICE: &str = "CR1-000017";
const NORMALISER: &str = "probe";
const BROKER: &str = "lab";

fn peer(name: &str) -> Peer {
    Peer {
        principal: name.into(),
        client_id: name.into(),
    }
}

fn policy<const N: usize>(inventory: [[String; 3]; N]) -> Result<BrokerPolicy, Box<dyn Error>> {
    let mut grants = Vec::new();
    for [user, access, topic] in inventory {
        grants.push(Grant {
            peer: peer(&user),
            access: match access.as_str() {
                "publish" => Access::Publish,
                "receive" => Access::Receive,
                _ => return Err(Failure::Configuration.into()),
            },
            topic,
        });
    }
    Ok(BrokerPolicy {
        broker: BROKER.into(),
        grants,
    })
}

async fn assignment(database: &PgConnectOptions) -> Result<Mapping, Box<dyn Error>> {
    let authority = ExternalIdentifierAuthority::new("lab")?;
    let channel = RegisteredIdentityChannel {
        tenant_id: TenantId::new("tenant-a")?,
        channel_id: ProtocolChannelId::new("lab-a")?,
        authority: Some(authority.clone()),
        selection: ProtocolRouteSelection {
            world: ProtocolAdmissionWorld::Identity,
            package: ProtocolPackageRef::new(
                ProtocolPackageId::new("canrover.fms")?,
                ProtocolPackageVersion::new("1")?,
            ),
        },
    };
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(database.clone())
        .await?;
    let claim = DeviceIdentityClaim::new("canrover".into(), DEVICE.into())?;
    let route = PostgresProtocolRoutingRepository::new(pool.clone())
        .resolve(&channel, &claim)
        .await?
        .ok_or(Failure::Rejected)?;
    pool.close().await;
    if route.route.device_asset_id.as_str() != "asset-01"
        || route.route.revision.get() != 1
        || route.route.policy_version != Some(1)
        || route.release.artifact_digest().as_bytes().as_slice() != fs::read("digest")?
    {
        return Err(Failure::Rejected.into());
    }
    Ok(Mapping {
        org: "demo".into(),
        device: peer(DEVICE),
        normaliser: peer(NORMALISER),
        authority,
        route,
        norm: std::collections::BTreeSet::new(),
    })
}

async fn stage(db: &mut PgConnection, input: Delivery<'_>) -> Result<(), Failure> {
    // This fixture table exists only in the drill database. Preserve opaque
    // input for comparison without attributing liveness or applying state.
    sqlx::query("INSERT INTO lab.snapshots ( topic, payload) VALUES ( $1, $2)")
        .bind(input.topic)
        .bind(input.payload)
        .execute(db)
        .await
        .map_err(|_| Failure::Unavailable)?;
    Ok(())
}

async fn run() -> Result<(), Box<dyn Error>> {
    let ip: Ipv4Addr = env::args().nth(1).ok_or(Failure::Configuration)?.parse()?;
    let database: PgConnectOptions = env::var("DATABASE_URL")?.parse()?;
    if !ip.is_private()
        || !matches!(database.get_host(), "127.0.0.1" | "localhost")
        || !database
            .get_database()
            .is_some_and(|db| db.starts_with("mqtt_"))
    {
        return Err(Failure::Configuration.into());
    }
    let mut mapping = assignment(&database).await?;
    if env::args().nth(2).as_deref() == Some("--normaliser") {
        mapping
            .norm
            .extend([Norm::Telemetry, Norm::Alarm, Norm::Event]);
    }
    let identity = Subscriber {
        broker: BROKER,
        peer: &mapping.normaliser,
        tenant: &mapping.route.route.tenant_id,
        channel: &mapping.route.route.channel_id,
    };
    let config = Config {
        host: ip.to_string(),
        port: 8883,
        client_id: NORMALISER.into(),
        org: "demo".into(),
        did: DEVICE.into(),
        max_payload: if mapping.norm.is_empty() {
            1400
        } else {
            16_384
        },
        ca: fs::read("ca.crt")?,
        certificate: fs::read("probe.crt")?,
        private_key: fs::read("probe.key")?,
        session_dir: "session".into(),
    };
    let inventory = fs::read("inventory.json")?;
    let policy = if mapping.norm.is_empty() {
        policy::<18>(serde_json::from_slice(&inventory)?)?
    } else {
        policy::<21>(serde_json::from_slice(&inventory)?)?
    };
    let mut termination =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut live = CanroverSubscriber::open(config, identity, &mapping, vec![], database).await?;
    let run = async {
        match env::args().nth(2).as_deref() {
            Some("--normaliser") => {
                live.serve_telemetry(
                    &policy,
                    fleetiq_domain::UnixTimeMillis::new(1_798_100_000_000),
                    None,
                )
                .await
            }
            Some("--state") => live.serve(&policy).await,
            Some("--application") => live.serve_application(&policy).await,
            _ => live.serve_with_snapshots(&policy, stage).await,
        }
    };
    let result = tokio::select! {
        biased;
        result = run => result,
        _signal = termination.recv() => Ok(()),
        () = tokio::time::sleep(Duration::from_secs(60)) => Err(Failure::Unavailable),
    };
    live.close().await?;
    Ok(result?)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error)
            if env::args().nth(2).as_deref() == Some("--normaliser")
                && error.downcast_ref::<Failure>() == Some(&Failure::Unavailable) =>
        {
            ExitCode::from(3)
        }
        Err(_) => ExitCode::FAILURE,
    }
}
