use super::{Delivery, EXPIRY, Effect, Handler, INPUTS, PACKET, Subscriber};
use crate::Failure::{self, Configuration, Rejected, Unavailable};
use rumqttc::{
    AsyncClient, ConnectionError, DisconnectReasonCode, Event, Incoming, ManualAck, Outgoing,
    PubAck, PubAckReason, Publish, PublishOptions, QoS, RetainForwardRule, StateError,
    SubscribeFilter, SubscribeReasonCode,
};
use std::{
    collections::VecDeque,
    time::{Duration, SystemTime},
};
use tokio::{
    sync::mpsc,
    time::{Instant, timeout, timeout_at},
};

const QOS: QoS = QoS::AtLeastOnce;
const DEADLINE: Duration = Duration::from_secs(5);

// Both windows survive connection replacement on the same owner.
#[derive(Default)]
pub(super) struct Window(VecDeque<(Instant, usize)>);

impl Window {
    fn charge(&mut self, size: usize, count: usize, bytes: usize) -> Result<(), Failure> {
        let now = Instant::now();
        while self
            .0
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) >= Duration::from_secs(1))
        {
            self.0.pop_front();
        }
        if self.0.len() >= count || self.0.iter().map(|(_, n)| n).sum::<usize>() + size > bytes {
            return Err(Rejected);
        }
        self.0.push_back((now, size));
        Ok(())
    }
}

fn validate(p: &Publish, prefix: &str, limit: usize) -> Result<(), Failure> {
    let suffix = std::str::from_utf8(&p.topic)
        .ok()
        .and_then(|topic| topic.strip_prefix(prefix))
        .ok_or(Rejected)?;
    if !INPUTS.contains(&suffix)
        || p.retain != matches!(suffix, "status" | "meta")
        || !(p.qos == QOS || (suffix == "tlm/live" && p.qos == QoS::AtMostOnce))
        || p.properties.is_some()
        || p.payload.len() > limit
    {
        return Err(Rejected);
    }
    Ok(())
}

struct Packet {
    publish: Publish,
    received: SystemTime,
    deadline: Instant,
}

impl Packet {
    fn live(&self) -> Result<(), Failure> {
        if Instant::now() >= self.deadline {
            return Err(Unavailable);
        }
        Ok(())
    }

    fn delivery(&self) -> Result<Delivery<'_>, Failure> {
        let p = &self.publish;
        Ok(Delivery {
            topic: std::str::from_utf8(&p.topic).map_err(|_| Rejected)?,
            payload: &p.payload,
            qos: p.qos as u8,
            retained: p.retain,
            duplicate: p.dup,
            received: self.received,
        })
    }
}

struct Link {
    client: AsyncClient,
    control: mpsc::Receiver<Event>,
    remaining_publish_ids: Option<u16>,
}

/// One outbox exchange on this subscribed connection.
pub struct Publisher<'a> {
    link: &'a mut Link,
    prefix: &'a str,
}

impl std::fmt::Debug for Publisher<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Publisher").finish_non_exhaustive()
    }
}

impl Publisher<'_> {
    /// Publish once at non-retained `QoS` 1. Keep the exact destination's
    /// live permit borrowed through this call.
    /// # Errors
    /// Rejects invalid topics, size, missing or mismatched positive PUBACK.
    pub async fn publish(self, topic: &str, body: Vec<u8>) -> Result<(), Failure> {
        if !super::output(self.prefix, topic, body.len()) {
            return Err(Rejected);
        }
        self.link.publish(topic, body).await
    }
}

fn disconnected(reason: DisconnectReasonCode) -> Failure {
    match reason {
        DisconnectReasonCode::SessionTakenOver => Failure::Session,
        DisconnectReasonCode::NormalDisconnection
        | DisconnectReasonCode::ServerBusy
        | DisconnectReasonCode::ServerShuttingDown
        | DisconnectReasonCode::KeepAliveTimeout => Unavailable,
        _ => Rejected,
    }
}

pub(super) async fn run(sub: &mut Subscriber, mut handler: impl Handler) -> Result<(), Failure> {
    let (client, mut events) = AsyncClient::builder(sub.options.clone())
        .capacity(1)
        .build();
    let (packets, mut deliveries) = mpsc::channel(1);
    let (responses, control) = mpsc::channel(2);
    let mut link = Link {
        client,
        control,
        remaining_publish_ids: sub.normaliser.as_ref().map(|_| super::PUBLISH_IDS),
    };
    let ping = tokio::sync::Notify::new();
    let network = async {
        loop {
            let event = events.poll().await.map_err(|error| match error {
                ConnectionError::SessionStateMismatch { .. }
                | ConnectionError::SessionStore(_)
                | ConnectionError::SessionRestore(_) => Failure::Session,
                ConnectionError::MqttState(StateError::ServerDisconnect {
                    reason_code, ..
                }) => disconnected(reason_code),
                ConnectionError::Io(_)
                | ConnectionError::Timeout(_)
                | ConnectionError::MqttState(
                    StateError::Io(_)
                    | StateError::AwaitPingResp
                    | StateError::ConnectionAborted
                    | StateError::CollisionTimeout,
                ) => Unavailable,
                ConnectionError::MqttState(StateError::Unsolicited(_))
                    if sub.normaliser.is_some() =>
                {
                    Unavailable
                }
                ConnectionError::MqttState(_) => Rejected,
                _ => Configuration,
            })?;
            match event {
                Event::Incoming(Incoming::PingResp) => ping.notify_one(),
                Event::Outgoing(Outgoing::PingReq) => {}
                Event::Incoming(Incoming::Disconnect(d)) => {
                    return Err(disconnected(d.reason_code));
                }
                Event::Incoming(Incoming::Publish(publish)) => {
                    validate(&publish, &sub.prefix, sub.max_payload)?;
                    sub.inbound.charge(publish.payload.len(), 16, 32_768)?;
                    let packet = Packet {
                        publish,
                        received: SystemTime::now(),
                        deadline: Instant::now() + DEADLINE,
                    };
                    packets.try_send(packet).map_err(|_| Rejected)?;
                }
                _ => responses.try_send(event).map_err(|_| Rejected)?,
            }
        }
    };
    // A disconnect cancels the entire epoch, including callbacks and queued
    // redeliveries. No callback can run before a fresh exact SUBACK.
    tokio::select! {
        biased;
        result = network => result,
        result = async {
            timeout(DEADLINE, async {
                let resumed = link.subscribe(&sub.prefix).await?;
                handler.subscribed(resumed).await
            }).await.map_err(|_| Unavailable)??;
            let ack = format!("{}ack", sub.prefix);
            let mut work = sub.normaliser.as_deref();
            let mut next = Instant::now();
            loop {
                if link.remaining_publish_ids == Some(0) {
                    return Err(Unavailable);
                }
                tokio::select! {
                    biased;
                    () = async {
                        if next > Instant::now() { tokio::time::sleep_until(next).await; }
                    }, if work.is_some() => {
                        let prefix = work.ok_or(Configuration)?;
                        let sender = Publisher { link: &mut link, prefix };
                        if !timeout(DEADLINE, handler.publish_next(sender)).await.map_err(|_| Unavailable)?? {
                            work = None;
                        }
                        next = Instant::now() + Duration::from_millis(125);
                    }
                    input = deliveries.recv() => {
                        let packet = input.ok_or(Unavailable)?;
                        let exchange = link.exchange(&mut handler, &packet, &ack, &mut sub.receipts);
                        timeout_at(packet.deadline, exchange).await.map_err(|_| Unavailable)??;
                        work = sub.normaliser.as_deref();
                    }
                    () = async { ping.notified().await; handler.refresh().await } => {
                        work = sub.normaliser.as_deref();
                    }
                }
            }
        } => result,
    }
}

impl Link {
    async fn subscribe(&mut self, prefix: &str) -> Result<bool, Failure> {
        let Some(Event::Incoming(Incoming::ConnAck(ack))) = self.control.recv().await else {
            return Err(Configuration);
        };
        // rumqttc wraps PUBLISH identifiers at the negotiated inflight
        // limit. Keep one in flight and reconnect before any ID can repeat,
        // including across receipts and normaliser messages.
        if let Some(remaining_publish_ids) = &mut self.remaining_publish_ids
            && let Some(max) = ack.properties.as_ref().and_then(|p| p.receive_max)
        {
            *remaining_publish_ids = (*remaining_publish_ids).min(max);
        }
        if ack.properties.is_some_and(|p| {
            p.session_expiry_interval.is_some_and(|n| n < EXPIRY)
                || p.receive_max == Some(0)
                || p.max_qos == Some(0)
                || p.retain_available == Some(0)
                || p.max_packet_size.is_some_and(|n| n < PACKET)
                || p.assigned_client_identifier.is_some()
                || p.server_keep_alive.is_some_and(|n| n != 2)
        }) {
            return Err(Configuration);
        }
        let filters = INPUTS.map(|suffix| SubscribeFilter {
            preserve_retain: true,
            retain_forward_rule: RetainForwardRule::OnNewSubscribe,
            ..SubscribeFilter::new(format!("{prefix}{suffix}"), QOS)
        });
        self.client
            .try_subscribe_many(filters)
            .map_err(|_| Unavailable)?;
        let Some(Event::Outgoing(Outgoing::Subscribe(id))) = self.control.recv().await else {
            return Err(Configuration);
        };
        let Some(Event::Incoming(Incoming::SubAck(grant))) = self.control.recv().await else {
            return Err(Configuration);
        };
        if grant.pkid != id
            || grant.return_codes.len() != INPUTS.len()
            || grant
                .return_codes
                .iter()
                .any(|code| *code != SubscribeReasonCode::Success(QOS))
        {
            return Err(Configuration);
        }
        Ok(ack.session_present)
    }

    async fn publish(&mut self, topic: &str, payload: Vec<u8>) -> Result<(), Failure> {
        if let Some(left) = &mut self.remaining_publish_ids {
            *left = left.checked_sub(1).ok_or(Unavailable)?;
        }
        self.client
            .try_publish(topic, payload, PublishOptions::new(QOS))
            .map_err(|_| Unavailable)?;
        let Some(Event::Outgoing(Outgoing::Publish(id))) = self.control.recv().await else {
            return Err(Unavailable);
        };
        let Some(Event::Incoming(Incoming::PubAck(reply))) = self.control.recv().await else {
            return Err(Unavailable);
        };
        if reply.reason == PubAckReason::NotAuthorized {
            return Err(Rejected);
        }
        if reply.pkid != id || reply.reason != PubAckReason::Success {
            return Err(Unavailable);
        }
        Ok(())
    }

    async fn exchange(
        &mut self,
        handler: &mut impl Handler,
        packet: &Packet,
        ack: &str,
        receipts: &mut Window,
    ) -> Result<(), Failure> {
        packet.live()?;
        let (proof, receipt) = handler.commit(packet.delivery()?).await?;
        packet.live()?;
        let publish = &packet.publish;
        if let Some(payload) = receipt {
            if publish.qos != QOS || publish.retain || !(1..=512).contains(&payload.len()) {
                return Err(Rejected);
            }
            let _permit = handler.authorize(&proof, Effect::Receipt(ack)).await?;
            packet.live()?;
            receipts.charge(payload.len(), 8, 2048)?;
            self.publish(ack, payload).await?;
        }
        if publish.qos == QOS {
            packet.live()?;
            let _permit = handler
                .authorize(&proof, Effect::Settle(packet.delivery()?.topic))
                .await?;
            packet.live()?;
            let id = publish.pkid;
            self.client
                .try_manual_ack(ManualAck::PubAck(PubAck::new(id, None)))
                .map_err(|_| Unavailable)?;
            if self.control.recv().await != Some(Event::Outgoing(Outgoing::PubAck(id))) {
                return Err(Unavailable);
            }
        }
        Ok(())
    }
}
