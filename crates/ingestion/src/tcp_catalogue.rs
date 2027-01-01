//! One synthetic CAN signal. The selection window is historical UTC,
//! independent of receipt time and of the transport that supplied the frame.
use fleetiq_protocol_host::record::telemetry::{Clock, Evidence, Item, RecordError, Sample};

pub use fleetiq_protocol_host::record::telemetry::Reading;

/// Complete effective window of a pinned fixture assignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Assignment {
    /// Immutable assignment revision.
    pub id: i64,
    /// Synthetic definition 1 or 2.
    pub catalogue: i16,
    /// Inclusive UTC start.
    pub from_ms: i64,
    /// Exclusive UTC end.
    pub until_ms: i64,
    /// Symmetric capture uncertainty in milliseconds.
    pub uncertainty_ms: i32,
}

/// Validated, host-delimited original observations.
pub struct Observations<'a>(Evidence<'a>);

impl<'a> Observations<'a> {
    /// Decode only after complete agreement and exact-copy lookup.
    /// # Errors
    /// Malformed telemetry is a bounded content error.
    pub fn decode(item: Item<'a>) -> Result<Self, RecordError> {
        item.decode().map(Self)
    }

    /// The original verified evidence, including uninterpreted samples.
    #[must_use]
    pub const fn evidence(&self) -> &Evidence<'a> {
        &self.0
    }

    /// Interpret in wire order. A slot alone cannot bind an unknown clock.
    pub fn interpret(
        &self,
        assignment: Option<Assignment>,
    ) -> impl Iterator<Item = (&Sample<'a>, Outcome)> {
        self.0
            .samples
            .iter()
            .map(move |sample| (sample, interpret(sample, self.0.clock, assignment)))
    }
}

/// A signal value in half units or an explicit reason for its absence.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// No assignment covers this capture.
    Unbound,
    /// A time window crosses a boundary or lacks UTC.
    Uncertain,
    /// No matching frame definition.
    Unknown,
    /// Known identifier with incompatible frame layout.
    Layout,
    /// Synthetic equipment measurement.
    Signal(u32),
}

fn interpret(sample: &Sample<'_>, clock: Clock, assignment: Option<Assignment>) -> Outcome {
    let Some(binding) = assignment else {
        return Outcome::Unbound;
    };
    if clock == Clock::Uptime {
        return Outcome::Uncertain;
    }
    let time = i128::from(sample.capture_ms);
    let radius = i128::from(binding.uncertainty_ms);
    let start = i128::from(binding.from_ms);
    let end = i128::from(binding.until_ms);
    if time + radius < start || time - radius >= end {
        return Outcome::Unbound;
    }
    if time - radius < start || time + radius >= end {
        return Outcome::Uncertain;
    }
    if sample.bus != 0 || sample.slot != 1 || sample.id != 0x301 || sample.extended() {
        return Outcome::Unknown;
    }
    if !sample.matches_layout(false, 8) {
        return Outcome::Layout;
    }
    let Some(word) = sample.payload.first_chunk() else {
        return Outcome::Layout;
    };
    let raw = u32::from(u16::from_be_bytes(*word));
    match binding.catalogue {
        1 => Outcome::Signal(raw * 2),
        2 => Outcome::Signal(raw),
        _ => Outcome::Unbound,
    }
}

impl std::fmt::Debug for Observations<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Observations")
            .field("count", &self.0.samples.len())
            .finish_non_exhaustive()
    }
}

/// Clock pair tied to an original, validated event.
#[derive(Debug)]
pub struct BenchAnchor<'a> {
    item: Item<'a>,
    utc: u64,
    uptime: u64,
}

impl<'a> BenchAnchor<'a> {
    /// Validate one event and retain the pair only for `CLOCK_ANCHOR`.
    /// # Errors
    /// Malformed events follow the normal quarantine path.
    pub fn decode(item: Item<'a>, period: u32) -> Result<Option<Self>, RecordError> {
        use fleetiq_protocol_host::record::telemetry::event::Kind;
        let event = item.decode_event(period)?;
        Ok(match event.kind {
            Kind::Anchor(uptime) => Some(Self {
                item,
                utc: event.base_ms,
                uptime,
            }),
            _ => None,
        })
    }

    /// Return UTC and uptime milliseconds only for the identical body.
    #[must_use]
    pub fn pair(&self, body: &[u8]) -> Option<(u64, u64)> {
        (self.item.body() == body).then_some((self.utc, self.uptime))
    }
}
