//! Private transport drill only. The driver supplies exact expected bytes
//! and a controlled disposition. No decoder or application store is involved.
use fleetiq_mqtt::{
    Failure,
    canrover::{Config, Delivery, Effect, Handler, Subscriber},
};
use std::{
    env, fs,
    future::ready,
    io::{self, Read},
    net::Ipv4Addr,
    process::ExitCode,
};
use tokio::sync::mpsc;

const ACK: &str = "fms/v1/demo/dev/CR1-000017/ack";

struct Control(mpsc::Receiver<u8>);

impl Handler for Control {
    type Confirmation = String;

    fn subscribed(&mut self, resumed: bool) -> impl Future<Output = Result<(), Failure>> {
        println!("{}", if resumed { "resumed" } else { "new" });
        ready(Ok(()))
    }

    async fn commit(&mut self, input: Delivery<'_>) -> Result<(String, Option<Vec<u8>>), Failure> {
        println!("{}", if input.duplicate { "retry" } else { "received" });
        let decision = self.0.recv().await.ok_or(Failure::Configuration)?;
        let expected = fs::read("expected").map_err(|_| Failure::Configuration)?;
        let actual = [input.qos, u8::from(input.retained)]
            .into_iter()
            .chain(input.topic.bytes())
            .chain([0])
            .chain(input.payload.iter().copied());
        if !actual.eq(expected) {
            return Err(Failure::Configuration);
        }
        let receipt = match decision {
            b'r' => {
                println!("rollback");
                return Err(Failure::Unavailable);
            }
            b'c' => Some(fs::read("receipt").map_err(|_| Failure::Configuration)?),
            b'n' => None,
            _ => return Err(Failure::Configuration),
        };
        println!("committed");
        Ok((input.topic.into(), receipt))
    }

    fn authorize(
        &mut self,
        original: &String,
        effect: Effect<'_>,
    ) -> impl Future<Output = Result<impl Sized + '_, Failure>> {
        match effect {
            Effect::Receipt(ACK) => println!("receipt"),
            Effect::Settle(topic) if topic == original => println!("settle"),
            _ => return ready(Err(Failure::Rejected)),
        }
        ready(Ok(()))
    }
}

fn config() -> io::Result<Config> {
    let mut args = env::args().skip(1);
    let ip: Ipv4Addr = args
        .next()
        .and_then(|v| v.parse().ok())
        .filter(Ipv4Addr::is_private)
        .ok_or(io::ErrorKind::InvalidInput)?;
    Ok(Config {
        host: ip.to_string(),
        port: 8883,
        client_id: "probe".into(),
        org: "demo".into(),
        did: "CR1-000017".into(),
        max_payload: args
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or(io::ErrorKind::InvalidInput)?,
        ca: fs::read("ca.crt")?,
        certificate: fs::read("probe.crt")?,
        private_key: fs::read("probe.key")?,
        session_dir: "session".into(),
    })
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let Ok(mut subscriber) = config()
        .map_err(|_| Failure::Configuration)
        .and_then(Subscriber::open)
    else {
        return ExitCode::FAILURE;
    };
    let (tx, rx) = mpsc::channel(1);
    // Keep the network polling across the driver's commit barrier.
    std::thread::spawn(move || {
        for byte in io::stdin().lock().bytes().map_while(Result::ok) {
            if tx.blocking_send(byte).is_err() {
                break;
            }
        }
    });
    match subscriber.serve(Control(rx)).await {
        Err(error) => {
            println!("{error}");
            ExitCode::FAILURE
        }
        Ok(()) => ExitCode::SUCCESS,
    }
}
