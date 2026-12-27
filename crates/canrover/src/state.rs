//! FMS 4.3.2 and 4.3.4. The component checks structure, the host also
//! compares identity against the original commissioned topic.
use crate::{
    boot,
    cbor::{Map, array, number, text},
};
use std::num::NonZeroU32;
mod metadata;
pub use metadata::{IdList, Origin};

/// Reported operating mode. An offline Will is subject to a grace period.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    /// Collecting and publishing.
    Online,
    /// One or more device faults.
    Degraded,
    /// Service session or firmware work.
    Maintenance,
    /// Will or clean shutdown.
    Offline,
}

/// Status ordering within a connection. A Will has no uptime.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Report {
    /// First after connect.
    Birth(u32),
    /// Change or periodic heartbeat.
    Update(u32),
    /// Clean shutdown.
    Shutdown(u32),
    /// Broker-published terminal message.
    Will,
}

/// Validated device report. Missing heartbeat uses the previous period or
/// the profile default. A Will cannot reconcile queue alerts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Status {
    /// Creating boot.
    boot: NonZeroU32,
    /// Connection attempt within this boot.
    connection: NonZeroU32,
    /// Event and uptime in seconds where applicable.
    report: Report,
    /// Device-reported state only.
    mode: Mode,
    /// Optional heartbeat period in seconds.
    heartbeat: Option<u32>,
    /// Presence of the queue.stuck reason.
    stuck: bool,
    published: Option<u64>,
    queues: Option<Queues>,
    // Presence only. Equipment never consumes the device alarm sequence.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) can_faults: u16,
}

/// A complete non-Will status set. Keys name device conditions only.
#[derive(Eq, PartialEq)]
pub struct AlarmSnapshot<'a> {
    boot: NonZeroU32,
    queues: Queues,
    listed: std::collections::BTreeMap<u32, (&'a str, Option<u8>)>,
}

impl std::fmt::Debug for AlarmSnapshot<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlarmSnapshot").finish_non_exhaustive()
    }
}

impl<'a> AlarmSnapshot<'a> {
    /// Creating boot, including after an E ring reset.
    #[must_use]
    pub const fn boot(&self) -> NonZeroU32 {
        self.boot
    }

    /// First sequence outside this snapshot.
    #[must_use]
    pub const fn next_sequence(&self) -> u32 {
        self.queues.events.next
    }

    /// Full E window, shared by events and device alarms.
    #[must_use]
    pub const fn events(&self) -> QueueWindow {
        self.queues.events
    }

    /// Full T window, shared by telemetry and diagnostics.
    #[must_use]
    pub const fn telemetry(&self) -> QueueWindow {
        self.queues.telemetry
    }

    /// Unique activation sequences with the reported key and optional bus.
    pub fn entries(&self) -> impl Iterator<Item = (u32, &'a str, Option<u8>)> {
        self.listed.iter().map(|(&id, &(key, bus))| (id, key, bus))
    }
}

/// Bounded, non-secret projection of a retained publication.
#[derive(Debug, PartialEq, Eq)]
pub enum Snapshot {
    /// Current configuration replaces the entire previous slot set.
    Metadata {
        /// Boot that published this configuration.
        boot: NonZeroU32,
        /// Optional publication timestamp in UTC milliseconds.
        published: Option<u64>,
        /// Validated list evidence per slot.
        lists: Vec<IdList>,
    },
    /// Status, including the minimal offline Will.
    Status(Status),
}

pub(super) fn validate<'a>(map: &Map<'a>) -> Option<(Snapshot, Option<AlarmSnapshot<'a>>)> {
    map.version()?;
    let boot = NonZeroU32::new(map.number("b")?)?;
    let did = map.text("did")?;
    if !(3..=32).contains(&did.len())
        || did.starts_with('-')
        || !did
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'-')
        || map.get("sq").is_some()
        || map.get("ring").is_some()
        || !matches!(map.get("h"), None | Some([0xf4]))
    {
        return None;
    }
    if map.get("tp").is_some() {
        boot::utc(map, "tp")?;
    }
    match map.text("mt")? {
        "status" => status(map, boot),
        "meta" => Some((
            Snapshot::Metadata {
                boot,
                published: map.unsigned("tp"),
                lists: metadata::lists(map)?,
            },
            None,
        )),
        _ => None,
    }
}

pub(super) fn key(value: &str) -> Option<()> {
    (value.len() <= 64
        && value.as_bytes().first()?.is_ascii_lowercase()
        && value.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        }))
    .then_some(())
}

pub(super) fn slot(value: &str) -> Option<()> {
    matches!(value.as_bytes(), b"dev" | [b'a', b'1'..=b'9']).then_some(())
}

// One registry covers events, alarms and status reasons (§4.3.5).
// A compatible addition has no key-specific semantics on this host.
pub(super) fn event_severity(name: &str) -> Option<std::ops::RangeInclusive<u32>> {
    match name {
        "device.boot" | "device.shutdown" | "clock.anchor" => Some(0..=0),
        "can.id_lost" | "clock.step" | "cfg.changed" => Some(1..=1),
        "queue.dropped" | "queue.reset" | "modem.recovery" | "cfg.reverted" | "sec.auth_fail"
        | "sec.cmd_reject" | "sec.tls_fail" => Some(2..=2),
        "queue.error" => Some(3..=3),
        "fota.state" => Some(0..=3),
        _ => None,
    }
}

pub(super) fn alarm_severity(name: &str) -> Option<u32> {
    match name {
        "can.bus_off" | "can.open_failed" => Some(3),
        "can.error_passive" | "can.no_frames" => Some(2),
        _ => None,
    }
}

pub(super) fn check_alarm(name: &str, bus: Option<u32>, severity: Option<u32>) -> Option<()> {
    key(name)?;
    if name.starts_with("data.")
        || (name.starts_with("can.") && bus.is_none())
        || bus.is_some_and(|n| n > 15)
        || severity.is_some_and(|n| n > 4)
    {
        return None;
    }
    if event_severity(name).is_some()
        || matches!(
            name,
            "clock.unsynced"
                | "queue.full"
                | "queue.stuck"
                | "device.error"
                | "fota.running"
                | "service.unlocked"
                | "power.loss"
        )
    {
        return None;
    }
    severity
        .zip(alarm_severity(name))
        .is_none_or(|(actual, expected)| actual == expected)
        .then_some(())
}

fn status<'a>(map: &Map<'a>, boot: NonZeroU32) -> Option<(Snapshot, Option<AlarmSnapshot<'a>>)> {
    let connection = NonZeroU32::new(map.number("cn")?)?;
    let mode = match map.text("st")? {
        "online" => Mode::Online,
        "degraded" => Mode::Degraded,
        "maintenance" => Mode::Maintenance,
        "offline" => Mode::Offline,
        _ => return None,
    };
    let report = match (map.text("ev")?, mode) {
        ("lwt", Mode::Offline) => Report::Will,
        ("shutdown", Mode::Offline) => Report::Shutdown(map.number("up")?),
        (_, Mode::Offline) => return None,
        ("birth", _) => Report::Birth(map.number("up")?),
        ("change" | "hb", _) => Report::Update(map.number("up")?),
        _ => return None,
    };
    let alarms = if report == Report::Will {
        if ["q", "up", "alm", "why", "hb", "tp"]
            .iter()
            .any(|k| map.get(k).is_some())
        {
            return None;
        }
        None
    } else {
        Some(queues_and_alarms(map, boot)?)
    };
    let heartbeat = optional_number(map, "hb").ok()?;
    if heartbeat.is_some_and(|n| !(60..=3600).contains(&n)) {
        return None;
    }
    let reasons = array(map.get("why").unwrap_or(&[0x80]))?;
    if mode == Mode::Degraded && reasons.is_empty() {
        return None;
    }
    let mut stuck = false;
    for item in reasons {
        let reason = text(item)?;
        key(reason)?;
        stuck |= reason == "queue.stuck";
    }
    if stuck && mode != Mode::Degraded {
        return None;
    }
    Some((
        Snapshot::Status(Status {
            queues: alarms.as_ref().map(|a| a.queues),
            #[cfg(not(target_arch = "wasm32"))]
            can_faults: alarms
                .iter()
                .flat_map(AlarmSnapshot::entries)
                .filter(|(_, key, _)| key.starts_with("can."))
                .filter_map(|(_, _, bus)| bus)
                .fold(0, |mask, bus| mask | (1 << bus)),
            published: map.unsigned("tp"),
            boot,
            connection,
            report,
            mode,
            heartbeat,
            stuck,
        }),
        alarms,
    ))
}

fn queues_and_alarms<'a>(map: &Map<'a>, boot: NonZeroU32) -> Option<AlarmSnapshot<'a>> {
    let q = Map::parse(map.get("q")?)?;
    if optional_number(&q, "pct").ok()?.is_some_and(|n| n > 100) {
        return None;
    }
    let telemetry = queue(q.get("t")?)?;
    let events = queue(q.get("e")?)?;
    let mut listed = std::collections::BTreeMap::new();
    for alarm in array(map.get("alm")?)? {
        let fields = array(alarm)?;
        let [reason, source, aid, bus] = fields.as_slice() else {
            return None;
        };
        let key = text(reason)?;
        let bus = if *bus == [0xf6] {
            None
        } else {
            Some(number(bus)?)
        };
        check_alarm(key, bus, None)?;
        let bus = bus.map(u8::try_from).transpose().ok()?;
        let id = number(aid)?;
        if text(source)? != "dev" || id >= events.next || listed.insert(id, (key, bus)).is_some() {
            return None;
        }
    }
    Some(AlarmSnapshot {
        boot,
        queues: Queues { events, telemetry },
        listed,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Queues {
    events: QueueWindow,
    telemetry: QueueWindow,
}

impl Queues {
    fn advances(self, old: Self) -> bool {
        // Keep the existing E ordering for alarm resynchronization.
        // A T-only change cannot revive a lower E boundary.
        self.events.next > old.events.next
            || (self.events.next == old.events.next
                && self.telemetry.next >= old.telemetry.next
                && self.events.oldest >= old.events.oldest
                && self.telemetry.oldest >= old.telemetry.oldest
                && (self.telemetry.next > old.telemetry.next
                    || self.events.advances(old.events)
                    || self.telemetry.advances(old.telemetry)))
    }
}

/// A ring's outstanding window and inclusive open drop range.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueueWindow {
    /// Oldest sequence without a receipt, or next when empty.
    pub oldest: u32,
    /// First sequence not yet assigned.
    pub next: u32,
    /// Overwrites, skips and failed writes may span received positions.
    pub drops: Option<(u32, u32)>,
}

impl QueueWindow {
    fn advances(self, old: Self) -> bool {
        self.oldest > old.oldest
            || match (self.drops, old.drops) {
                (Some(_), None) => true,
                (Some((start, end)), Some((old_start, old_end))) => {
                    start <= old_start && end >= old_end && (start, end) != (old_start, old_end)
                }
                _ => false,
            }
    }
}

fn queue(bytes: &[u8]) -> Option<QueueWindow> {
    let positions = array(bytes)?;
    let [oldest, next, rest @ ..] = positions.as_slice() else {
        return None;
    };
    let oldest = number(oldest)?;
    let next = number(next)?;
    let drops = match rest {
        [] => None,
        [start, end] => {
            let (start, end) = (number(start)?, number(end)?);
            (start <= end && end < next).then_some(())?;
            Some((start, end))
        }
        _ => return None,
    };
    (oldest <= next).then_some(QueueWindow {
        oldest,
        next,
        drops,
    })
}

fn optional_number(map: &Map<'_>, name: &str) -> Result<Option<u32>, ()> {
    map.get(name).map(|v| number(v).ok_or(())).transpose()
}

impl Status {
    /// Creating boot.
    #[must_use]
    pub const fn boot(self) -> NonZeroU32 {
        self.boot
    }

    /// Connection attempt within this boot.
    #[must_use]
    pub const fn connection(self) -> NonZeroU32 {
        self.connection
    }

    /// Event and uptime in seconds where applicable.
    #[must_use]
    pub const fn report(self) -> Report {
        self.report
    }

    /// Device-reported state only.
    #[must_use]
    pub const fn mode(self) -> Mode {
        self.mode
    }

    /// Optional heartbeat period in seconds.
    #[must_use]
    pub const fn heartbeat(self) -> Option<u32> {
        self.heartbeat
    }

    /// Presence of the queue.stuck reason.
    #[must_use]
    pub const fn stuck(self) -> bool {
        self.stuck
    }

    /// FMS 4.5.3 and 4.9.5. A terminal report closes its connection.
    /// Within one uptime second prefer a comparable publication
    /// timestamp. Otherwise use the ordered broker stream for advancing
    /// queues or distinct changes to mode, queue alert or heartbeat period.
    #[must_use]
    pub fn supersedes(self, old: Self) -> bool {
        let connection = (self.boot, self.connection);
        let previous = (old.boot, old.connection);
        if connection != previous {
            return connection > previous;
        }
        let current = match old.report {
            Report::Will | Report::Shutdown(_) => return false,
            Report::Birth(up) | Report::Update(up) => up,
        };
        match self.report {
            Report::Will => true,
            Report::Shutdown(up) => up >= current,
            Report::Update(up) => {
                if up != current {
                    return up > current;
                }
                if matches!(old.report, Report::Birth(_)) {
                    return true;
                }
                // A larger separation inside one uptime second signals a
                // clock discontinuity, not reversed publication order.
                if let (Some(new), Some(prior)) = (self.published, old.published)
                    && (1..1000).contains(&new.abs_diff(prior))
                {
                    return new > prior;
                }
                self.queues
                    .zip(old.queues)
                    .is_some_and(|(new, prior)| new.advances(prior))
                    || (self.mode, self.stuck, self.heartbeat)
                        != (old.mode, old.stuck, old.heartbeat)
            }
            Report::Birth(_) => false,
        }
    }
}
