//! Pure receiver transitions. One instance per socket, one external operation
//! at a time. The runtime owns the clock, admission, custody and every write.
use crate::{
    record_routes::validate_id,
    tcp_custody::{Disposition, RecordCopy},
    tcp_reset::{Decision, Declaration},
};
use fleetiq_protocol_host::record::{Phase, Preflight, expected_packet, preflight};
use fleetiq_protocol_sdk::record_wire::RecordIdentity;
use std::{collections::VecDeque, num::NonZeroU64};

/// Listener capabilities chosen by the trusted host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Profile {
    /// No connections enabled.
    #[default]
    Disabled,
    /// HELLO, heartbeat and queue numbering controls.
    Control,
    /// Controls and raw TELEMETRY only.
    Telemetry,
    /// EVENT and TELEMETRY custody plus reply-free snapshots.
    Records,
}

/// Opaque completion correlation. Never reuse a socket ID across sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket {
    socket: NonZeroU64,
    operation: u64,
}

/// Host observation for a single exact-copy transaction.
#[derive(Clone, Copy, Debug)]
pub enum Storage<'a> {
    /// Confirmed by commit or fresh full-body lookup.
    Proven(RecordCopy<'a>, &'a Disposition),
    /// No durable effect.
    Failed,
    /// May have committed. Resolve on exact replay.
    Unknown,
}

/// Session inputs in monotonic elapsed milliseconds. Never use event UTC.
#[derive(Clone, Copy)]
pub enum Event<'a> {
    /// Ordered TCP bytes within the available capacity.
    Bytes(&'a [u8]),
    /// Wake for the current deadline. Obsolete wakes are harmless.
    Wake,
    /// Exact HELLO authorized with an owner generation, or explicitly refused.
    Authorized(Ticket, Option<NonZeroU64>),
    /// Result for the requested ordinal in the retained original packet.
    Stored(Ticket, Storage<'a>),
    /// Finish best-effort snapshot handling without a reply.
    Observed(Ticket),
    /// Exact decision after commit, or withheld on unavailable evidence.
    Decided(Ticket, Option<Decision>),
    /// Complete write delivered under the required fence.
    Written(Ticket),
    /// End of stream, including truncated input.
    Eof,
    /// Lost ownership of this socket.
    Replaced,
    /// Shutdown, adapter failure or interrupted write.
    Cancel,
}

impl std::fmt::Debug for Event<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Event")
            .field(&std::mem::discriminant(self))
            .finish()
    }
}

/// Terminal reason. A closed instance ignores further input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// Disabled profile.
    Disabled,
    /// Invalid frame, phase or completion.
    Invalid,
    /// Invalid monotonic time or exhausted bounds.
    Limit,
    /// Assembly expired, including equality.
    Expired,
    /// Explicit refusal was delivered.
    Refused,
    /// Peer went away.
    Eof,
    /// A successor acquired ownership.
    Replaced,
    /// Local cancellation.
    Cancelled,
}

/// Semantic reply. The runtime owns encoding and partial writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// True for an accepted registration.
    Welcome(bool),
    /// Exact peer probe token.
    Pong([u8; 4]),
    /// Echo only the declaration retained for this ticket.
    Reset(Declaration, Decision),
    /// One proven outcome for the original item.
    Receipt {
        /// Full original identifier.
        key: RecordIdentity,
        /// Receipt digest.
        digest: [u8; 16],
        /// True for a committed permanent failure.
        quarantined: bool,
    },
}

/// Execute in order. Revalidate the supplied owner before custody and delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Check the exact HELLO against an authenticated registration.
    Authorize(Ticket),
    /// Decide a reset under the current owner and custody lock.
    Reset(Ticket, NonZeroU64, Declaration),
    /// Inspect one nonpersistent snapshot on this generation.
    Snapshot(Ticket, NonZeroU64),
    /// Validate the complete packet and settle this zero-based item under the owner.
    Settle(Ticket, NonZeroU64, usize),
    /// A refusal alone can be written without an owner.
    Write(Ticket, Option<NonZeroU64>, Reply),
    /// Retire pending work without undoing any commit.
    Cancel(Ticket),
    /// Dispose of this socket only.
    Close(End),
}

impl Effect {
    /// Correlation for asynchronous runtime operations.
    #[must_use]
    pub const fn ticket(self) -> Option<Ticket> {
        match self {
            Self::Authorize(t)
            | Self::Reset(t, ..)
            | Self::Snapshot(t, _)
            | Self::Settle(t, _, _)
            | Self::Write(t, _, _) => Some(t),
            Self::Cancel(_) | Self::Close(_) => None,
        }
    }
}

/// Bounded, volatile state. No payloads are printed by diagnostics.
pub struct Session {
    socket: NonZeroU64,
    profile: Profile,
    assembly_ms: u64,
    elapsed: u64,
    deadline: Option<u64>,
    prefix: Vec<u8>,
    packets: VecDeque<Vec<u8>>,
    owner: Option<NonZeroU64>,
    ordinal: usize,
    serial: u64,
    pending: Option<Effect>,
    closed: bool,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("elapsed", &self.elapsed)
            .field("closed", &self.closed)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Create a fresh receiver before reading any peer bytes.
    #[must_use]
    pub fn new(socket: NonZeroU64, profile: Profile) -> Self {
        Self {
            socket,
            profile,
            assembly_ms: 30_000,
            elapsed: 0,
            deadline: None,
            prefix: Vec::new(),
            packets: VecDeque::new(),
            owner: None,
            ordinal: 0,
            serial: 0,
            pending: None,
            closed: false,
        }
    }

    /// Configure future assembly windows. The rc.3 default is 30 seconds.
    #[must_use]
    pub const fn with_assembly_timeout(mut self, millis: NonZeroU64) -> Self {
        self.assembly_ms = millis.get();
        self
    }

    /// Absolute monotonic wake time. Reconcile the runtime timer after every step.
    #[must_use]
    pub const fn deadline(&self) -> Option<u64> {
        self.deadline
    }

    /// Current authorized owner, absent until WELCOME delivery.
    #[must_use]
    pub const fn owner(&self) -> Option<NonZeroU64> {
        self.owner
    }

    /// Remaining read budget across the active packet, backlog and partial prefix.
    #[must_use]
    pub fn capacity(&self) -> usize {
        if self.closed || self.profile == Profile::Disabled {
            return 0;
        }
        1280 - self.prefix.len() - self.packets.iter().map(Vec::len).sum::<usize>()
    }

    /// Borrow the exact original packet only for its active operation.
    #[must_use]
    pub fn packet(&self, ticket: Ticket) -> Option<&[u8]> {
        if self.pending?.ticket()? != ticket {
            return None;
        }
        self.packets.front().map(Vec::as_slice)
    }

    /// Exact preflighted device ID, only while this HELLO awaits authorization.
    #[must_use]
    pub fn hello(&self, ticket: Ticket) -> Option<&[u8]> {
        if self.pending != Some(Effect::Authorize(ticket)) {
            return None;
        }
        body(self.packet(ticket)?).ok()
    }

    /// Advance once. Expiration takes precedence over input at the deadline.
    #[must_use]
    pub fn step(&mut self, now: u64, event: Event<'_>) -> Vec<Effect> {
        if self.closed {
            return Vec::new();
        }
        let previous = self.serial;
        match self.advance(now, event) {
            Ok(()) if self.serial != previous => self.pending.into_iter().collect(),
            Ok(()) => Vec::new(),
            Err(end) => {
                self.closed = true;
                self.deadline = None;
                self.prefix.clear();
                self.packets.clear();
                self.owner = None;
                self.pending
                    .take()
                    .and_then(Effect::ticket)
                    .map(Effect::Cancel)
                    .into_iter()
                    .chain([Effect::Close(end)])
                    .collect()
            }
        }
    }

    fn advance(&mut self, now: u64, event: Event<'_>) -> Result<(), End> {
        if self.profile == Profile::Disabled {
            return Err(End::Disabled);
        }
        if now < self.elapsed {
            return Err(End::Limit);
        }
        self.elapsed = now;
        if self.deadline.is_some_and(|at| now >= at) {
            return Err(End::Expired);
        }
        match event {
            Event::Eof => return Err(End::Eof),
            Event::Replaced => return Err(End::Replaced),
            Event::Cancel => return Err(End::Cancelled),
            Event::Wake => return Ok(()),
            Event::Bytes(bytes) => self.receive(bytes)?,
            Event::Decided(t, _)
            | Event::Authorized(t, _)
            | Event::Observed(t)
            | Event::Stored(t, _)
            | Event::Written(t) => {
                if self.pending.and_then(Effect::ticket) != Some(t) {
                    return Ok(());
                }
                self.complete(event)?;
            }
        }
        self.drive()
    }

    fn receive(&mut self, bytes: &[u8]) -> Result<(), End> {
        if bytes.is_empty() {
            return Ok(());
        }
        if bytes.len() > self.capacity() {
            return Err(End::Limit);
        }
        self.prefix.extend_from_slice(bytes);
        while !self.prefix.is_empty() {
            let phase = if self.owner.is_some() {
                Phase::Authorized
            } else {
                if !self.packets.is_empty() {
                    return Err(End::Invalid);
                }
                Phase::Hello
            };
            match preflight(&self.prefix, phase) {
                Preflight::Close => return Err(End::Invalid),
                Preflight::NeedMore => {
                    if self.deadline.is_none() {
                        self.deadline = Some(
                            self.elapsed
                                .checked_add(self.assembly_ms)
                                .ok_or(End::Limit)?,
                        );
                    }
                    break;
                }
                Preflight::Ready(checked) => {
                    let packet = checked.bytes();
                    match packet.get(10) {
                        Some(1) => {
                            validate_id(body(packet)?).map_err(|_| End::Invalid)?;
                        }
                        Some(3..=5) => {}
                        Some(0x10) if self.profile == Profile::Telemetry => {}
                        Some(0x10..=0x13) if self.profile == Profile::Records => {}
                        _ => return Err(End::Invalid),
                    }
                    let size = packet.len();
                    self.packets.push_back(self.prefix.drain(..size).collect());
                    self.deadline = None;
                }
            }
        }
        Ok(())
    }

    fn next_ticket(&mut self) -> Result<Ticket, End> {
        self.serial = self.serial.checked_add(1).ok_or(End::Limit)?;
        Ok(Ticket {
            socket: self.socket,
            operation: self.serial,
        })
    }

    fn drive(&mut self) -> Result<(), End> {
        while self.pending.is_none() && !self.packets.is_empty() {
            let packet = self.packets.front().ok_or(End::Invalid)?;
            self.pending = Some(match packet.get(10) {
                Some(1) => Effect::Authorize(self.next_ticket()?),
                Some(3) => {
                    let token = body(packet)?.try_into().map_err(|_| End::Invalid)?;
                    Effect::Write(self.next_ticket()?, self.owner, Reply::Pong(token))
                }
                Some(5) => {
                    let request = Declaration::parse(body(packet)?).ok_or(End::Invalid)?;
                    Effect::Reset(
                        self.next_ticket()?,
                        self.owner.ok_or(End::Invalid)?,
                        request,
                    )
                }
                Some(4) => {
                    self.packets.pop_front();
                    continue;
                }
                Some(0x12 | 0x13) => {
                    Effect::Snapshot(self.next_ticket()?, self.owner.ok_or(End::Invalid)?)
                }
                Some(0x10 | 0x11) => {
                    if self.ordinal >= usize::from(*packet.get(11).ok_or(End::Invalid)?) {
                        self.packets.pop_front();
                        self.ordinal = 0;
                        continue;
                    }
                    Effect::Settle(
                        self.next_ticket()?,
                        self.owner.ok_or(End::Invalid)?,
                        self.ordinal,
                    )
                }
                _ => return Err(End::Invalid),
            });
        }
        Ok(())
    }

    fn complete(&mut self, event: Event<'_>) -> Result<(), End> {
        match (self.pending.take(), event) {
            (Some(Effect::Authorize(_)), Event::Authorized(_, owner)) => {
                self.pending = Some(Effect::Write(
                    self.next_ticket()?,
                    owner,
                    Reply::Welcome(owner.is_some()),
                ));
            }
            (Some(Effect::Reset(_, owner, request)), Event::Decided(_, decision)) => {
                if let Some(status) = decision {
                    self.pending = Some(Effect::Write(
                        self.next_ticket()?,
                        Some(owner),
                        Reply::Reset(request, status),
                    ));
                } else {
                    self.packets.pop_front();
                }
            }
            (Some(Effect::Snapshot(..)), Event::Observed(_)) => {
                self.packets.pop_front();
            }
            (Some(Effect::Settle(_, owner, index)), Event::Stored(_, result)) => {
                if let Storage::Proven(copy, proof) = result {
                    let reply = receipt(
                        self.packets.front().ok_or(End::Invalid)?,
                        index,
                        copy,
                        proof,
                    )?;
                    self.pending = Some(Effect::Write(self.next_ticket()?, Some(owner), reply));
                }
                self.ordinal += 1;
            }
            (Some(Effect::Write(_, owner, reply)), Event::Written(_)) => {
                match reply {
                    Reply::Welcome(false) => return Err(End::Refused),
                    Reply::Welcome(true) => self.owner = owner,
                    Reply::Pong(_) | Reply::Reset(..) => {}
                    Reply::Receipt { .. } => return Ok(()),
                }
                self.packets.pop_front();
            }
            _ => return Err(End::Invalid),
        }
        Ok(())
    }
}

// Single-item control packets have passed complete host preflight.
fn body(packet: &[u8]) -> Result<&[u8], End> {
    packet
        .get(14..packet.len().saturating_sub(5))
        .ok_or(End::Invalid)
}

fn receipt(
    packet: &[u8],
    ordinal: usize,
    copy: RecordCopy<'_>,
    proof: &Disposition,
) -> Result<Reply, End> {
    let spans = expected_packet(packet).ok_or(End::Invalid)?;
    let item = spans.items.get(ordinal).ok_or(End::Invalid)?;
    let start = usize::from(item.offset);
    let bytes = packet
        .get(start..start + usize::from(item.size))
        .ok_or(End::Invalid)?;
    let (digest, quarantined) = match proof {
        Disposition::Accepted { digest, .. } => (*digest, false),
        Disposition::Quarantined { digest, .. } => (*digest, true),
    };
    if copy.body() != bytes || digest != copy.digest() {
        return Err(End::Invalid);
    }
    Ok(Reply::Receipt {
        key: item.key.ok_or(End::Invalid)?,
        digest,
        quarantined,
    })
}
