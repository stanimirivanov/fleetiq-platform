//! Synthetic MQTT 5 subscriber qualification against deployment's isolated lab.
mod store;
mod window;

use rumqttc::{
    AsyncClient, ClientError, ConnectionError, Event, EventLoop, Incoming, ManualAck, MqttOptions,
    Outgoing, PubAck, PubAckReason, PublishOptions, QoS, SubscribeReasonCode, Transport,
};
use std::{env, fs, net::Ipv4Addr, time::Duration};
use window::{Ticket, Window};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const TOPIC: &str = "lab/alpha/data";
const FIRST: &[u8] = &[0, 0xff, 1];
const SECOND: &[u8] = &[0, 0xfe, 2];
const THIRD: &[u8] = &[0, 0xfd, 3];
const QOS: QoS = QoS::AtLeastOnce;

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let ip = args.next().ok_or("missing address")?.parse::<Ipv4Addr>()?;
    let phase = args.next().ok_or("missing phase")?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(30), run(ip, &phase)).await?
        })?;
    println!("MQTT {phase} complete");
    Ok(())
}

fn options(ip: Ipv4Addr, identity: &str, ca: &str, wrong_name: bool) -> Result<MqttOptions> {
    let host = if wrong_name {
        "wrong.invalid".to_owned()
    } else {
        ip.to_string()
    };
    let mut options = MqttOptions::new(identity, (host, 8883));
    let credentials = (
        fs::read(format!("{identity}.crt"))?,
        fs::read(format!("{identity}.key"))?,
    );
    options
        .set_transport(Transport::tls(fs::read(ca)?, Some(credentials), None))
        .set_socket_connector(move |_, _| tokio::net::TcpStream::connect((ip, 8883)))
        .set_keep_alive(2);
    window::configure(&mut options);
    Ok(options)
}

fn build(options: MqttOptions) -> (AsyncClient, EventLoop) {
    AsyncClient::builder(options).capacity(1).build()
}

async fn reject_invalid_tls(ip: Ipv4Addr) -> Result<()> {
    for (ca, wrong_name, reason) in [
        ("stranger.crt", false, "UnknownIssuer"),
        ("ca.crt", true, "NotValidForName"),
    ] {
        let (_client, mut events) = build(options(ip, "probe", ca, wrong_name)?);
        // The client's TLS error type is private. Match the pinned Rustls
        // certificate cause, never a generic network failure or timeout.
        match events.poll().await {
            Err(ConnectionError::Tls(error)) if format!("{error:?}").contains(reason) => {
                eprintln!("TLS rejected {reason}");
            }
            _ => return Err("expected certificate validation failure".into()),
        }
    }
    Ok(())
}

async fn connected(events: &mut EventLoop, resumed: bool) -> Result<()> {
    let Event::Incoming(Incoming::ConnAck(ack)) = events.poll().await? else {
        return Err("missing CONNACK".into());
    };
    if ack.session_present != resumed
        || ack
            .properties
            .and_then(|p| p.session_expiry_interval)
            .is_some_and(|s| s != 600)
    {
        return Err("unexpected session state or expiry".into());
    }
    eprintln!("CONNACK session_present={resumed}");
    Ok(())
}

async fn publish_burst(ip: Ipv4Addr) -> Result<()> {
    let (publisher, mut events) = build(options(ip, "alpha", "ca.crt", false)?);
    connected(&mut events, false).await?;
    for bytes in [FIRST, SECOND, THIRD] {
        publisher.try_publish(TOPIC, bytes, PublishOptions::new(QOS))?;
        let Event::Outgoing(Outgoing::Publish(packet)) = events.poll().await? else {
            return Err("missing publisher PUBLISH".into());
        };
        if !matches!(events.poll().await?, Event::Incoming(Incoming::PubAck(ack)) if ack.pkid == packet && ack.reason == PubAckReason::Success)
        {
            return Err("publisher refused".into());
        }
        eprintln!("publisher PUBACK {packet}");
    }
    Ok(())
}

async fn receive(
    events: &mut EventLoop,
    window: &mut Window,
    bytes: &[u8],
    dup: bool,
) -> Result<Ticket> {
    let Event::Incoming(Incoming::Publish(publish)) = events.poll().await? else {
        return Err("missing delivery".into());
    };
    if publish.qos != QOS
        || publish.retain
        || publish.dup != dup
        || publish.topic != TOPIC
        || publish.payload != bytes
    {
        return Err("wrong QoS, flags, topic or bytes".into());
    }
    eprintln!("subscriber PUBLISH {} dup={dup}", publish.pkid);
    Ok(window.admit(publish.pkid)?)
}

async fn barrier(events: &mut EventLoop) -> Result<()> {
    if !matches!(events.poll().await?, Event::Outgoing(Outgoing::PingReq))
        || !matches!(events.poll().await?, Event::Incoming(Incoming::PingResp))
    {
        return Err("early ACK, excess delivery or keepalive failure".into());
    }
    eprintln!("PINGREQ PINGRESP while confirmation withheld");
    Ok(())
}

async fn release(
    client: &AsyncClient,
    events: &mut EventLoop,
    window: &mut Window,
    ticket: Ticket,
) -> Result<()> {
    for packet in window.confirm(ticket)? {
        client.try_manual_ack(ManualAck::PubAck(PubAck::new(packet, None)))?;
        if events.poll().await? != Event::Outgoing(Outgoing::PubAck(packet)) {
            return Err("missing manual PUBACK".into());
        }
        eprintln!("confirmed subscriber PUBACK {packet}");
    }
    Ok(())
}

async fn run(ip: Ipv4Addr, phase: &str) -> Result<()> {
    if phase == "start" {
        reject_invalid_tls(ip).await?;
    }
    let mut config = options(ip, "probe", "ca.crt", false)?;
    config
        .set_clean_start(false)
        .set_session_expiry_interval(Some(600))
        .set_session_store_scope("lab")
        .set_session_store(store::Store::open(env::current_dir()?)?);
    let (client, mut events) = build(config);
    match phase {
        "start" => {
            connected(&mut events, false).await?;
            client.try_subscribe(TOPIC, QOS)?;
            if !matches!(
                client.try_subscribe(TOPIC, QOS),
                Err(ClientError::RequestChannelFull(_))
            ) {
                return Err("bounded request queue failed".into());
            }
            let Event::Outgoing(Outgoing::Subscribe(packet)) = events.poll().await? else {
                return Err("missing SUBSCRIBE".into());
            };
            if !matches!(events.poll().await?, Event::Incoming(Incoming::SubAck(ack)) if ack.pkid == packet && ack.return_codes == [SubscribeReasonCode::Success(QOS)])
            {
                return Err("QoS 1 not granted".into());
            }
            eprintln!("queue full then drained, SUBACK QoS 1");
            publish_burst(ip).await?;
            let first = receive(&mut events, &mut Window::new(1), FIRST, false).await?;
            barrier(&mut events).await?;
            fs::write("prior-id", first.packet.to_be_bytes())?;
        }
        "resume" => {
            connected(&mut events, true).await?;
            let mut window = Window::new(2);
            let current = receive(&mut events, &mut window, FIRST, true).await?;
            let prior = Ticket {
                owner: 1,
                sequence: 1,
                packet: u16::from_be_bytes(
                    fs::read("prior-id")?
                        .try_into()
                        .map_err(|_| "invalid packet id")?,
                ),
            };
            if prior.packet != current.packet || window.confirm(prior).is_ok() {
                return Err("replaced owner was not fenced".into());
            }
            eprintln!("old owner rejected on reused packet id");
            barrier(&mut events).await?;
            release(&client, &mut events, &mut window, current).await?;
            let second = receive(&mut events, &mut window, SECOND, false).await?;
            release(&client, &mut events, &mut window, second).await?;
            let third = receive(&mut events, &mut window, THIRD, false).await?;
            release(&client, &mut events, &mut window, third).await?;
        }
        "lost" => {
            fs::remove_file("checkpoint")?;
            if !matches!(
                events.poll().await,
                Err(ConnectionError::SessionStateMismatch { .. })
            ) {
                return Err("lost local checkpoint did not stop resume".into());
            }
            eprintln!("broker-only resume rejected");
        }
        _ => return Err("unknown phase".into()),
    }
    Ok(())
}
