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

pub(super) fn validate(map: &Map<'_>) -> Option<Snapshot> {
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
        "status" => status(map, boot).map(Snapshot::Status),
        "meta" => Some(Snapshot::Metadata {
            boot,
            published: map.unsigned("tp"),
            lists: metadata::lists(map)?,
        }),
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

fn status(map: &Map<'_>, boot: NonZeroU32) -> Option<Status> {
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
    if report == Report::Will {
        if ["q", "up", "alm", "why", "hb", "tp"]
            .iter()
            .any(|k| map.get(k).is_some())
        {
            return None;
        }
    } else {
        check_queues_and_alarms(map)?;
    }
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
    Some(Status {
        published: map.unsigned("tp"),
        boot,
        connection,
        report,
        mode,
        heartbeat,
        stuck,
    })
}

fn check_queues_and_alarms(map: &Map<'_>) -> Option<()> {
    let q = Map::parse(map.get("q")?)?;
    if optional_number(&q, "pct").ok()?.is_some_and(|n| n > 100) {
        return None;
    }
    for ring in ["e", "t"] {
        let positions = array(q.get(ring)?)?;
        if !matches!(positions.len(), 2 | 4) {
            return None;
        }
        for item in positions {
            number(item)?;
        }
    }
    for alarm in array(map.get("alm")?)? {
        let fields = array(alarm)?;
        let [reason, source, aid, bus] = fields.as_slice() else {
            return None;
        };
        key(text(reason)?)?;
        slot(text(source)?)?;
        number(aid)?;
        if *bus != [0xf6] && number(bus)? > 15 {
            return None;
        }
    }
    Some(())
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
    /// For updates within one uptime second, prefer a later publication
    /// timestamp. With no ordering clock, use the serialized broker stream
    /// for distinct changes to mode, queue alert or heartbeat period.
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
                (self.mode, self.stuck, self.heartbeat) != (old.mode, old.stuck, old.heartbeat)
            }
            Report::Birth(_) => false,
        }
    }
}
