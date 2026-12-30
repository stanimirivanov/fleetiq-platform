//! Explicit engineering exceptions. No platform route or normaliser outputs.
#[path = "plaintext_bench/custody.rs"]
mod custody;

use fleetiq_canrover::BootProfile;
use fleetiq_mqtt::{
    Failure,
    canrover::{Delivery, Effect, Handler, Subscriber},
};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};
use std::{
    env, error::Error, fs, io::Read, net::Ipv4Addr, os::unix::fs::MetadataExt, process::ExitCode,
    time::Duration,
};
use tokio::{
    sync::Notify,
    time::{Instant, sleep, sleep_until, timeout},
};

#[derive(Default, serde::Deserialize)]
enum Mode {
    #[default]
    #[serde(skip)]
    Restricted,
    #[serde(rename = "adapted-j3")]
    AdaptedJ3,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    username: String,
    password: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    #[serde(default)]
    mode: Mode,
    host: Ipv4Addr,
    port: u16,
    transport: String,
    org: String,
    did: String,
    max_payload: usize,
    catalogue: String,
}

struct Owner {
    plan: Plan,
    digest: String,
    db: PgConnection,
    next_receipt: Instant,
}

impl Owner {
    async fn check(&self) -> Result<(), Failure> {
        check_profile(&self.digest).await
    }
}

fn read_private(path: &str) -> std::io::Result<Vec<u8>> {
    let owner = fs::metadata(".")?.uid();
    let invalid =
        |meta: &fs::Metadata| !meta.is_file() || meta.uid() != owner || meta.mode() & 0o077 != 0;
    let before = fs::symlink_metadata(path)?;
    if invalid(&before) {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    let file = fs::File::open(path)?;
    let opened = file.metadata()?;
    if invalid(&opened) || opened.dev() != before.dev() || opened.ino() != before.ino() {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    let mut bytes = Vec::new();
    file.take(4097).read_to_end(&mut bytes)?;
    if bytes.len() > 4096 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

struct Settings {
    plan: Plan,
    login: Option<Login>,
    digest: String,
}

fn read_settings() -> Result<Settings, Failure> {
    let mut bytes = read_private("bench.json").map_err(|_| Failure::Configuration)?;
    let plan: Plan = serde_json::from_slice(&bytes).map_err(|_| Failure::Configuration)?;
    let login = match plan.mode {
        Mode::Restricted => None,
        Mode::AdaptedJ3 => {
            let raw = read_private("mqtt-login.json").map_err(|_| Failure::Configuration)?;
            // Same unambiguous binding as bench.py, including every byte of the private login.
            bytes.push(0);
            bytes.extend_from_slice(&raw);
            Some(serde_json::from_slice(&raw).map_err(|_| Failure::Configuration)?)
        }
    };
    Ok(Settings {
        plan,
        login,
        digest: fingerprint(&bytes)?,
    })
}

async fn settings() -> Result<Settings, Failure> {
    timeout(
        Duration::from_secs(1),
        tokio::task::spawn_blocking(read_settings),
    )
    .await
    .map_err(|_| Failure::Configuration)?
    .map_err(|_| Failure::Configuration)?
}

async fn check_profile(digest: &str) -> Result<(), Failure> {
    if settings().await?.digest != digest {
        return Err(Failure::Configuration);
    }
    Ok(())
}

struct Proof {
    topic: String,
    receipt: Option<i64>,
}

fn fingerprint(bytes: &[u8]) -> Result<String, Failure> {
    use std::fmt::Write;
    let mut result = String::new();
    for byte in Sha256::digest(bytes) {
        write!(result, "{byte:02x}").map_err(|_| Failure::Configuration)?;
    }
    Ok(result)
}

impl Handler for &mut Owner {
    type Confirmation = Proof;

    async fn subscribed(&mut self, resumed: bool) -> Result<(), Failure> {
        self.check().await?;
        let prior: bool = sqlx::query_scalar(indoc::indoc! { r"
            SELECT EXISTS (
                    SELECT 1
                    FROM bench.connections)
            " })
        .fetch_one(&mut self.db)
        .await
        .map_err(custody::database_failure)?;
        if resumed != prior {
            return Err(Failure::Session);
        }
        sqlx::query(indoc::indoc! { r"
            INSERT INTO bench.connections (
                resumed)
            VALUES (
                $1)
            " })
        .bind(resumed)
        .execute(&mut self.db)
        .await
        .map_err(custody::database_failure)?;
        println!("subscribed");
        Ok(())
    }

    async fn commit(&mut self, input: Delivery<'_>) -> Result<(Proof, Option<Vec<u8>>), Failure> {
        self.check().await?;
        let profile = BootProfile {
            org: &self.plan.org,
            did: &self.plan.did,
            max_payload: self.plan.max_payload,
            artifact_sha256: [0; 32],
        };
        let result = custody::commit(&mut self.db, &profile, &input, &self.digest).await?;
        let mut proof = Proof {
            topic: input.topic.into(),
            receipt: None,
        };
        let bytes = result.map(|(ordinal, bytes)| {
            proof.receipt = Some(ordinal);
            bytes
        });
        Ok((proof, bytes))
    }

    async fn authorize(
        &mut self,
        proof: &Proof,
        effect: Effect<'_>,
    ) -> Result<impl Sized + '_, Failure> {
        match effect {
            Effect::Receipt(topic)
                if proof.receipt.is_some()
                    && topic == format!("fms/v1/{}/dev/{}/ack", self.plan.org, self.plan.did) =>
            {
                // Pace catch-up below the transport's unchanged rolling limit.
                sleep_until(self.next_receipt).await;
                self.next_receipt = Instant::now() + Duration::from_millis(135);
            }
            Effect::Settle(topic) if topic == proof.topic => {
                // The transport reached settlement only after the receipt PUBACK.
                if let Some(id) = proof.receipt {
                    sqlx::query(indoc::indoc! { r"
                        INSERT INTO bench.receipts (
                            delivery)
                        VALUES (
                            $1)
                        " })
                    .bind(id)
                    .execute(&mut self.db)
                    .await
                    .map_err(custody::database_failure)?;
                }
            }
            _ => return Err(Failure::Rejected),
        }
        self.check().await
    }
}

async fn serve(mut mqtt: Subscriber, mut owner: Owner, stop: &Notify) -> Result<(), Failure> {
    let mut delay = 1;
    loop {
        owner.check().await?;
        let start = Instant::now();
        match mqtt.serve_until(&mut owner, stop.notified()).await {
            Err(Failure::Unavailable) => {}
            result => return result,
        }
        if start.elapsed() >= Duration::from_secs(30) {
            delay = 1;
        }
        if delay > 16 {
            return Err(Failure::Unavailable);
        }
        tokio::select! {
            biased;
            () = stop.notified() => return Err(Failure::Session),
            () = sleep(Duration::from_secs(delay)) => {}
        }
        delay *= 2;
    }
}

async fn startup() -> Result<(Subscriber, Owner), Box<dyn Error>> {
    let Settings {
        plan,
        login,
        digest,
    } = settings().await?;
    let permission = match plan.mode {
        Mode::Restricted if plan.port == 1883 => "--restricted",
        Mode::Restricted => return Err(Failure::Configuration.into()),
        Mode::AdaptedJ3 => "--adapted-j3",
    };
    if !env::args().skip(1).eq([
        "--start",
        permission,
        "--emulator-off",
        "--sole-writer",
        "--disposable",
    ]) {
        return Err(Failure::Configuration.into());
    }
    let database: PgConnectOptions = env::var("DATABASE_URL")?.parse()?;
    let name = database.get_database().ok_or(Failure::Configuration)?;
    let run = name
        .strip_prefix("mqtt_joint_")
        .ok_or(Failure::Configuration)?;
    if plan.port == 0
        || plan.transport != "plaintext"
        || plan.max_payload != 1400
        || plan.catalogue != "es3000-enersys-v1"
        || env::var("BENCH_SHA256")? != digest
        || database.get_host() != "127.0.0.1"
        || database.get_username() != name
    {
        return Err(Failure::Configuration.into());
    }
    let mqtt = match login {
        Some(login) => Subscriber::open_adapted_j3(
            plan.host,
            plan.port,
            run,
            &plan.org,
            &plan.did,
            login.username,
            login.password,
        )?,
        None => Subscriber::open_plaintext_bench(plan.host, run, &plan.org, &plan.did)?,
    };
    let mut db = PgConnection::connect_with(&database).await?;
    let ready: bool = sqlx::query_scalar(indoc::indoc! { r"
        SELECT pg_try_advisory_lock(722)
            AND current_setting('fsync') = 'on'
            AND current_setting('synchronous_commit') = 'on'
            AND (
                SELECT digest
                FROM bench.binding) = $1
        " })
    .bind(&digest)
    .fetch_one(&mut db)
    .await?;
    if !ready {
        return Err(Failure::Configuration.into());
    }
    let owner = Owner {
        plan,
        digest,
        db,
        next_receipt: Instant::now(),
    };
    Ok((mqtt, owner))
}

async fn run() -> Result<(), Box<dyn Error>> {
    let (mqtt, owner) = timeout(Duration::from_secs(5), startup())
        .await
        .map_err(|_| Failure::Unavailable)??;
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let stop = Notify::new();
    let service = serve(mqtt, owner, &stop);
    tokio::pin!(service);
    tokio::select! {
        biased;
        _signal = term.recv() => (),
        signal = tokio::signal::ctrl_c() => signal?,
        result = &mut service => return Ok(result?),
    }
    stop.notify_one();
    println!("stopping");
    // Keep polling the same connection through receipt PUBACK and settlement.
    // An uncertain or interrupted exchange must never look like a clean J3 stop.
    timeout(Duration::from_secs(6), service)
        .await
        .map_err(|_| Failure::Session)??;
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match timeout(Duration::from_secs(7200), run())
        .await
        .unwrap_or_else(|_| Err(Failure::Unavailable.into()))
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!(
                "Bench stopped. Reconcile before resuming ({:?}).",
                error
                    .downcast_ref::<Failure>()
                    .copied()
                    .unwrap_or(Failure::Configuration)
            );
            ExitCode::FAILURE
        }
    }
}
