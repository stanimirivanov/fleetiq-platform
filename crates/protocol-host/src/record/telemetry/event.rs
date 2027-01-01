//! Queue-zero evidence. Resolve only chronology established by the reporting
//! period. Missing related records never invalidate a transition.
use super::{Clock, Cursor, Header, Item, RecordError, RecordIdentity};
use std::num::NonZeroU32;

/// Typed view of a single immutable event. The item retains every extension.
#[derive(Debug)]
pub struct Event<'a> {
    /// Original body and reporting identity.
    pub item: Item<'a>,
    /// Delivery priority independent of severity.
    pub priority: u8,
    /// Capture domain.
    pub clock: Clock,
    /// Observation time or end of loss interval.
    pub base_ms: u64,
    /// Seconds since synchronization, if known.
    pub age_s: Option<u32>,
    /// Validated event fields.
    pub kind: Kind<'a>,
}

/// Transport events preserve their own units and references.
#[derive(Debug, PartialEq, Eq)]
pub enum Kind<'a> {
    /// Uptime at the header's UTC instant.
    Anchor(u64),
    /// Allocated positions. An enclosing interval need not be contiguous loss.
    Dropped {
        /// Affected queue.
        queue: u8,
        /// Discard reason.
        reason: u8,
        /// Inclusive bounds within one period.
        range: std::ops::RangeInclusive<u32>,
        /// Exact local count when known.
        count: Option<NonZeroU32>,
    },
    /// Capture loss, distinct from sampling.
    CanLoss(Loss),
    /// Irreversible loss before sequence allocation.
    Prequeue(Loss),
    /// The referenced copy receives no disposition from this report.
    Error(u8, RecordIdentity),
    /// Device-reported occurrence, independent of inferred equipment alarms.
    Alarm(Transition<'a>),
    /// Unrecognized nonzero code and opaque payload.
    Other(u16, &'a [u8]),
}

/// One loss observation in the reporting boot and clock domain.
#[derive(Debug, PartialEq, Eq)]
pub struct Loss {
    /// Bus or device (255).
    pub scope: u8,
    /// Category or reason determines the unit.
    pub reason: u8,
    /// Zero on the wire means unknown quantity.
    pub count: Option<NonZeroU32>,
    /// None means unknown start. Zero denotes a point.
    pub duration_ms: Option<u32>,
    /// Historical slot and configuration reference when supplied.
    pub source: Option<(u8, u32)>,
}

/// One side of an alarm pair, independent of arrival order.
#[derive(Debug, PartialEq, Eq)]
pub struct Transition<'a> {
    /// False for clearance.
    pub active: bool,
    /// Standard or profile condition.
    pub code: u16,
    /// Reported severity.
    pub severity: u8,
    /// Controller or no bus (255).
    pub bus: u8,
    /// Device (0) or equipment slot.
    pub slot: u8,
    /// Original occurrence key within the authenticated device.
    pub activation: RecordIdentity,
    /// Optional opaque profile detail.
    pub detail: Option<&'a [u8]>,
}

impl<'a> Item<'a> {
    /// Decode after exact lookup. Supply the verified event period's starting
    /// boot, or zero for verified original continuity.
    /// # Errors
    /// Invalid content quarantines this item only.
    pub fn decode_event(self, period: u32) -> Result<Event<'a>, RecordError> {
        use RecordError::{Elements, Event as Invalid};
        let (mut input, header) = self.header(0)?;
        let mut value = None;
        let mut detail = None;
        let mut source = None;
        for _ in 0..header.count {
            let [tag] = input.array().ok_or(Elements)?;
            let bytes = input.value().ok_or(Elements)?;
            match tag {
                4 if value.is_none() => value = Some(bytes),
                0x82 if detail.is_none() => detail = Some(bytes),
                0x86 if source.is_none() => {
                    let [slot @ 1..=255, rest @ ..] = bytes else {
                        return Err(Invalid);
                    };
                    let reference = u32::from_be_bytes(rest.try_into().map_err(|_| Invalid)?);
                    if reference == 0 {
                        return Err(Invalid);
                    }
                    source = Some((*slot, reference));
                }
                0x80 | 0x83..=0x85 | 0x87..=0xff => {}
                5..=127 => return Err(RecordError::Critical(tag)),
                _ => return Err(Elements),
            }
        }
        if !input.0.is_empty() {
            return Err(Elements);
        }
        let kind = parse(
            value.ok_or(Elements)?,
            self.identity,
            period,
            &header,
            detail,
            source,
        )
        .ok_or(Invalid)?;
        Ok(Event {
            item: self,
            priority: header.priority,
            clock: header.clock,
            base_ms: header.base_ms,
            age_s: (header.age != u32::MAX).then_some(header.age),
            kind,
        })
    }
}

fn parse<'a>(
    bytes: &'a [u8],
    id: RecordIdentity,
    period: u32,
    header: &Header,
    detail: Option<&'a [u8]>,
    source: Option<(u8, u32)>,
) -> Option<Kind<'a>> {
    let mut input = Cursor(bytes);
    let code = u16::from_be_bytes(input.array()?);
    if code == 0
        || (code != 0x105 && detail.is_some())
        || (!matches!(code, 0x103 | 0x106) && source.is_some())
    {
        return None;
    }
    let kind = match code {
        0x101 => {
            if header.clock == Clock::Uptime {
                return None;
            }
            Kind::Anchor(u64::from_be_bytes(input.array()?))
        }
        0x102 => {
            let [queue @ 0..=1, reason @ 0..=5] = input.array()? else {
                return None;
            };
            let first = input.word()?;
            let last = input.word()?;
            let count = input.word()?;
            if first > last
                || (queue == 0 && last >= id.sequence)
                || u64::from(count) > u64::from(last - first) + 1
            {
                return None;
            }
            Kind::Dropped {
                queue,
                reason,
                range: first..=last,
                count: NonZeroU32::new(count),
            }
        }
        0x103 | 0x106 => {
            let [scope, reason] = input.array()?;
            match (code, scope, reason) {
                (0x103, 0..=1, 1) if source.is_none() => {}
                (0x103, 0..=1, 2) => {}
                (0x106, 0..=1, 1..=3) if header.priority == 1 => {}
                (0x106, 255, 4 | 5) if header.priority == 1 && source.is_none() => {}
                _ => return None,
            }
            let count = NonZeroU32::new(input.word()?);
            let duration = input.word()?;
            let duration_ms = (duration != u32::MAX).then_some(duration);
            if duration_ms.is_some_and(|d| u64::from(d) > header.base_ms) {
                return None;
            }
            let loss = Loss {
                scope,
                reason,
                count,
                duration_ms,
                source,
            };
            if code == 0x103 {
                Kind::CanLoss(loss)
            } else {
                Kind::Prequeue(loss)
            }
        }
        0x104 => {
            let [queue @ 0..=1, reason @ 0..=4] = input.array()? else {
                return None;
            };
            let target = input.reference(queue)?;
            if target.boot > id.boot || (queue == 0 && !earlier(target, id, period)) {
                return None;
            }
            Kind::Error(reason, target)
        }
        0x105 => Kind::Alarm(alarm(&mut input, id, period, detail)?),
        _ => return Some(Kind::Other(code, input.0)),
    };
    input.0.is_empty().then_some(kind)
}

fn earlier(target: RecordIdentity, report: RecordIdentity, period: u32) -> bool {
    target.boot <= report.boot && (target.boot < period || target.sequence < report.sequence)
}

impl Cursor<'_> {
    pub(super) fn word(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.array()?))
    }

    fn reference(&mut self, queue: u8) -> Option<RecordIdentity> {
        let boot = NonZeroU32::new(self.word()?)?.get();
        Some(RecordIdentity {
            queue,
            boot,
            sequence: self.word()?,
        })
    }
}

fn alarm<'a>(
    input: &mut Cursor<'_>,
    id: RecordIdentity,
    period: u32,
    detail: Option<&'a [u8]>,
) -> Option<Transition<'a>> {
    let [state @ 0..=1] = input.array()? else {
        return None;
    };
    let code = u16::from_be_bytes(input.array()?);
    let [severity @ 0..=3, bus @ (0..=1 | 255), slot] = input.array()? else {
        return None;
    };
    valid_scope(code, bus, slot).then_some(())?;
    let activation = input.reference(0)?;
    let active = state == 1;
    if (active && activation != id) || (!active && !earlier(activation, id, period)) {
        return None;
    }
    Some(Transition {
        active,
        code,
        severity,
        bus,
        slot,
        activation,
        detail,
    })
}

pub(super) fn valid_scope(code: u16, bus: u8, slot: u8) -> bool {
    match code {
        0 => false,
        0x1001..=0x1004 => bus <= 1 && slot == 0,
        0x1101 | 0x1102 => bus == 255 && slot == 0,
        _ => matches!(bus, 0..=1 | 255),
    }
}
