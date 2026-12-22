use std::collections::VecDeque;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Ticket {
    pub(crate) owner: u64,
    pub(crate) sequence: u64,
    pub(crate) packet: u16,
}

pub(crate) struct Window {
    owner: u64,
    sequence: u64,
    pending: VecDeque<(Ticket, bool)>,
}

pub(crate) const CAPACITY: u16 = 2;

impl Window {
    pub(crate) fn new(owner: u64) -> Self {
        Self {
            owner,
            sequence: 0,
            pending: VecDeque::new(),
        }
    }

    pub(crate) fn admit(&mut self, packet: u16) -> Result<Ticket, &'static str> {
        if packet == 0
            || self.pending.len() >= usize::from(CAPACITY)
            || self.pending.iter().any(|(t, _)| t.packet == packet)
        {
            return Err("invalid or full receive window");
        }
        self.sequence = self.sequence.checked_add(1).ok_or("sequence exhausted")?;
        let ticket = Ticket {
            owner: self.owner,
            sequence: self.sequence,
            packet,
        };
        self.pending.push_back((ticket, false));
        Ok(ticket)
    }

    pub(crate) fn confirm(&mut self, ticket: Ticket) -> Result<Vec<u16>, &'static str> {
        let (_, done) = self
            .pending
            .iter_mut()
            .find(|(t, confirmed)| *t == ticket && !confirmed)
            .ok_or("stale confirmation")?;
        *done = true;
        let mut released = Vec::new();
        while let Some(&(front, true)) = self.pending.front() {
            released.push(front.packet);
            self.pending.pop_front();
        }
        Ok(released)
    }
}

// Use an explicit single delivery on the pinned broker. A larger window
// may be exercised independently of the negotiated live limit.
pub(crate) fn configure(options: &mut rumqttc::MqttOptions) {
    options
        .set_ack_mode(rumqttc::AckMode::Manual)
        .set_max_packet_size(Some(4096))
        .set_receive_maximum(Some(1))
        .set_outgoing_inflight_upper_limit(1)
        .set_read_batch_size(1);
}
