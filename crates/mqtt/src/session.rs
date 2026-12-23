use crate::{Failure, Handler, Observation};
use Failure::{Configuration, Rejected, Unavailable};
use rumqttc::{
    AsyncClient, ConnectionError, Event, Incoming, ManualAck, MqttOptions, Outgoing, PubAck,
    PubAckReason, Publish, PublishOptions, QoS, SubscribeReasonCode,
};
use std::{
    collections::VecDeque,
    time::{Duration, SystemTime},
};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, timeout, timeout_at},
};

const QOS: QoS = QoS::AtLeastOnce;
const DEADLINE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Progress {
    pub(super) failures: u8,
    deliveries: VecDeque<Instant>,
    receipts: VecDeque<Instant>,
}

// With a 1024-byte total packet cap, ten publications also bound bytes to 10 KiB.
fn admit(window: &mut VecDeque<Instant>) -> Result<Instant, Failure> {
    let now = Instant::now();
    while window
        .front()
        .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(1))
    {
        window.pop_front();
    }
    if window.len() >= 10 {
        return Err(Rejected);
    }
    window.push_back(now);
    Ok(now)
}

struct Delivery {
    arrival: Instant,
    received: SystemTime,
    publish: Publish,
}

impl Delivery {
    // timeout_at polls the inner future first. A confirmation that becomes
    // ready at the deadline must never enqueue a live effect.
    fn require_live(&self) -> Result<(), Failure> {
        if Instant::now() >= self.arrival + DEADLINE {
            return Err(Unavailable);
        }
        Ok(())
    }
}

type Evidence = watch::Sender<Option<(Observation, Instant)>>;

struct Link {
    evidence: Evidence,
    client: AsyncClient,
    control: mpsc::Receiver<Event>,
    deliveries: mpsc::Receiver<Delivery>,
}

pub(super) async fn connect(
    options: MqttOptions,
    uplink: &str,
    receipt: &str,
    handler: &impl Handler,
    progress: &mut Progress,
) -> Result<(), Failure> {
    let (client, mut events) = AsyncClient::builder(options).capacity(1).build();
    let (packets, deliveries) = mpsc::channel(1);
    let (responses, control) = mpsc::channel(2);
    let (evidence, mut updates) = watch::channel(None);
    let link = Link {
        evidence: evidence.clone(),
        client,
        control,
        deliveries,
    };
    let Progress {
        deliveries,
        receipts,
        failures,
    } = progress;
    let network = std::pin::pin!(poll(
        async || events.poll().await,
        packets,
        responses,
        deliveries,
        uplink,
        evidence
    ));
    // A single replaceable observation cannot stall the network or accumulate
    // old heartbeats. Drop pending writes with the rest of the connection.
    tokio::select! {
        biased;
        result = link.run(network, handler, uplink, receipt, receipts, failures) => result,
        () = async {
            while updates.changed().await.is_ok() {
                let latest = *updates.borrow_and_update();
                if let Some((event, at)) = latest && at.elapsed() < DEADLINE {
                    handler.observe(event).await;
                }
            }
        } => Err(Unavailable),
    }
}

#[cfg(test)]
mod schedules;

impl Link {
    async fn run(
        mut self,
        network: impl Future<Output = Result<(), Failure>>,
        handler: &impl Handler,
        uplink: &str,
        receipt: &str,
        receipts: &mut VecDeque<Instant>,
        failures: &mut u8,
    ) -> Result<(), Failure> {
        // Never cancel an individual poll to run a callback. Replacing the epoch
        // drops both futures, both queues and the client together.
        tokio::select! {
            biased;
            result = network => result,
            result = async {
                timeout(DEADLINE, self.subscribe(uplink)).await.map_err(|_| Unavailable)??;
                self.evidence.send_replace(Some((Observation::Subscribed, Instant::now())));
                eprintln!("MQTT subscription ready");
                loop {
                    let delivery = self.deliveries.recv().await.ok_or(Unavailable)?;
                    let deadline = delivery.arrival + DEADLINE;
                    delivery.require_live()?;
                    let exchange = self.exchange(handler, uplink, receipt, delivery, receipts);
                    timeout_at(deadline, exchange).await.map_err(|_| Unavailable)??;
                    *failures = 0;
                }
            } => result,
        }
    }
}

async fn poll(
    mut next: impl AsyncFnMut() -> Result<Event, ConnectionError>,
    packets: mpsc::Sender<Delivery>,
    responses: mpsc::Sender<Event>,
    traffic: &mut VecDeque<Instant>,
    uplink: &str,
    evidence: Evidence,
) -> Result<(), Failure> {
    let mut ping_pending = false;
    loop {
        match next().await.map_err(|e| match e {
            ConnectionError::SessionStateMismatch { .. }
            | ConnectionError::SessionStore(_)
            | ConnectionError::SessionRestore(_) => Failure::Session,
            ConnectionError::Tls(_) | ConnectionError::ConnectionRefused(_) => Configuration,
            _ => Unavailable,
        })? {
            Event::Outgoing(Outgoing::PingReq) => ping_pending = true,
            Event::Incoming(Incoming::PingResp) => {
                if std::mem::take(&mut ping_pending) {
                    refresh_grant(&evidence);
                }
            }
            Event::Incoming(Incoming::Disconnect(_)) => return Err(Unavailable),
            Event::Incoming(Incoming::Publish(p)) => {
                if p.qos != QOS
                    || p.retain
                    || p.properties.is_some()
                    || p.topic != uplink
                    || p.pkid == 0
                    || !(23..=54).contains(&p.payload.len())
                {
                    return Err(Rejected);
                }
                packets
                    .try_send(Delivery {
                        arrival: admit(traffic)?,
                        received: SystemTime::now(),
                        publish: p,
                    })
                    .map_err(|_| Rejected)?;
            }
            event => responses.try_send(event).map_err(|_| Rejected)?,
        }
    }
}

impl Link {
    async fn subscribe(&mut self, topic: &str) -> Result<(), Failure> {
        let Some(Event::Incoming(Incoming::ConnAck(ack))) = self.control.recv().await else {
            return Err(Configuration);
        };
        // The store rejects either unilateral loss. Subscribe on every epoch
        // and hold any queued redelivery until an exact fresh SUBACK.
        if ack.properties.is_some_and(|p| {
            p.session_expiry_interval.is_some_and(|n| n != 3600)
                || p.receive_max == Some(0)
                || p.max_qos == Some(0)
                || p.max_packet_size.is_some_and(|n| n < 1024)
                || p.assigned_client_identifier.is_some()
                || p.server_keep_alive.is_some_and(|n| n != 2)
        }) {
            return Err(Configuration);
        }
        self.evidence
            .send_replace(Some((Observation::Connected, Instant::now())));
        self.client
            .try_subscribe(topic, QOS)
            .map_err(|_| Unavailable)?;
        let Some(Event::Outgoing(Outgoing::Subscribe(id))) = self.control.recv().await else {
            return Err(Configuration);
        };
        let Some(Event::Incoming(Incoming::SubAck(grant))) = self.control.recv().await else {
            return Err(Configuration);
        };
        if grant.pkid != id || grant.return_codes != [SubscribeReasonCode::Success(QOS)] {
            return Err(Configuration);
        }
        Ok(())
    }

    async fn exchange(
        &mut self,
        handler: &impl Handler,
        uplink: &str,
        receipt: &str,
        delivery: Delivery,
        traffic: &mut VecDeque<Instant>,
    ) -> Result<(), Failure> {
        let confirmation = handler
            .accept(uplink, &delivery.publish.payload, delivery.received)
            .await?;
        delivery.require_live()?;
        let id = delivery.publish.pkid;
        self.client
            .try_manual_ack(ManualAck::PubAck(PubAck::new(id, None)))
            .map_err(|_| Unavailable)?;
        if self.control.recv().await != Some(Event::Outgoing(Outgoing::PubAck(id))) {
            return Err(Unavailable);
        }
        delivery.require_live()?;
        let payload = handler.receipt(confirmation).await?;
        delivery.require_live()?;
        admit(traffic)?;
        self.client
            .try_publish(receipt, payload.as_slice(), PublishOptions::new(QOS))
            .map_err(|_| Unavailable)?;
        let Some(Event::Outgoing(Outgoing::Publish(packet))) = self.control.recv().await else {
            return Err(Unavailable);
        };
        let Some(Event::Incoming(Incoming::PubAck(ack))) = self.control.recv().await else {
            return Err(Unavailable);
        };
        delivery.require_live()?;
        if ack.pkid != packet || ack.reason != PubAckReason::Success {
            return Err(Unavailable);
        }
        refresh_grant(&self.evidence);
        Ok(())
    }
}

// PINGRESP and successful receipt PUBACK share one observation write budget.
fn refresh_grant(evidence: &Evidence) {
    evidence.send_if_modified(|latest| {
        if let Some((Observation::Subscribed, at)) = latest
            && at.elapsed() >= Duration::from_secs(10)
        {
            *at = Instant::now();
            return true;
        }
        false
    });
}
