//! Explicit engineering exception. No platform route, credentials or normaliser outputs.
#[path = "plaintext_bench/custody.rs"]
mod custody;

use fleetiq_canrover::BootProfile;
use fleetiq_mqtt::{
    Failure,
    canrover::{Delivery, Effect, Handler, Subscriber},
};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};
use std::{env, error::Error, fs, net::Ipv4Addr, process::ExitCode, time::Duration};
use tokio::time::{Instant, sleep, sleep_until};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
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
    fn check(&self) -> Result<(), Failure> {
        let bytes = fs::read("bench.json").map_err(|_| Failure::Configuration)?;
        if fingerprint(&bytes)? != self.digest {
            return Err(Failure::Configuration);
        }
        Ok(())
    }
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
        self.check()?;
        let prior: bool = sqlx::query_scalar(indoc::indoc! { r"
            SELECT EXISTS (
                    SELECT 1
                    FROM bench.connections)
            " })
        .fetch_one(&mut self.db)
        .await
        .map_err(|_| Failure::Unavailable)?;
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
        .map_err(|_| Failure::Unavailable)?;
        println!("subscribed");
        Ok(())
    }

    async fn commit(&mut self, input: Delivery<'_>) -> Result<(Proof, Option<Vec<u8>>), Failure> {
        self.check()?;
        let profile = BootProfile {
            org: &self.plan.org,
            did: &self.plan.did,
            max_payload: self.plan.max_payload,
            artifact_sha256: [0; 32],
        };
        let result = custody::commit(&mut self.db, &profile, &input).await?;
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
                    .map_err(|_| Failure::Unavailable)?;
                }
            }
            _ => return Err(Failure::Rejected),
        }
        self.check()
    }
}

async fn serve(mut mqtt: Subscriber, mut owner: Owner) -> Result<(), Failure> {
    let mut delay = 1;
    loop {
        owner.check()?;
        let start = Instant::now();
        match mqtt.serve(&mut owner).await {
            Err(Failure::Unavailable) => {}
            result => return result,
        }
        if start.elapsed() >= Duration::from_secs(30) {
            delay = 1;
        }
        if delay > 16 {
            return Err(Failure::Unavailable);
        }
        sleep(Duration::from_secs(delay)).await;
        delay *= 2;
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    if !env::args().skip(1).eq([
        "--start",
        "--restricted",
        "--emulator-off",
        "--sole-writer",
        "--disposable",
    ]) {
        return Err(Failure::Configuration.into());
    }
    let bytes = fs::read("bench.json")?;
    let plan: Plan = serde_json::from_slice(&bytes)?;
    let digest = fingerprint(&bytes)?;
    let database: PgConnectOptions = env::var("DATABASE_URL")?.parse()?;
    let name = database.get_database().ok_or(Failure::Configuration)?;
    let run = name
        .strip_prefix("mqtt_joint_")
        .ok_or(Failure::Configuration)?;
    if plan.port != 1883
        || plan.transport != "plaintext"
        || plan.max_payload != 1400
        || plan.catalogue != "es3000-enersys-v1"
        || env::var("BENCH_SHA256")? != digest
        || database.get_host() != "127.0.0.1"
        || database.get_username() != name
    {
        return Err(Failure::Configuration.into());
    }
    let mqtt = Subscriber::open_plaintext_bench(plan.host, run, &plan.org, &plan.did)?;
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
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        biased;
        result = serve(mqtt, owner) => result?,
        _signal = term.recv() => (),
        signal = tokio::signal::ctrl_c() => signal?,
        () = sleep(Duration::from_secs(7200)) => return Err(Failure::Unavailable.into()),
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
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
