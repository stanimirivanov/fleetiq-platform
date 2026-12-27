//! Pinned FMS sections 4.3.5 through 4.3.7. Leave extensions in the exact CBOR.
use crate::{
    boot,
    cbor::{Map, array},
    state,
};

pub(super) fn validate(map: &Map<'_>) -> Option<()> {
    map.version()?;
    (map.number("b")? != 0).then_some(())?;
    map.number("sq")?;
    boot::timing(map)?;
    for name in ["org", "did"] {
        if map.get(name).is_some() {
            map.text(name)?;
        }
    }
    let ring = match map.text("mt")? {
        "evt" => {
            event(map)?;
            "e"
        }
        "alm" => {
            alarm(map)?;
            "e"
        }
        "diag" => {
            diagnostics(map)?;
            "t"
        }
        _ => return None,
    };
    (map.get("ring").is_none() || map.text("ring")? == ring).then_some(())
}

pub(super) fn device_source(map: &Map<'_>) -> bool {
    map.text("src") == Some("dev")
        && map.text("by") == Some("device")
        && map.text("k").is_none_or(|key| !key.starts_with("data."))
}

fn alarm(map: &Map<'_>) -> Option<()> {
    device_source(map).then_some(())?;
    let bus = if map.get("bus").is_some() {
        Some(map.number("bus")?)
    } else {
        None
    };
    state::check_alarm(map.text("k")?, bus, Some(map.number("sev")?))?;
    if let Some([first, ..]) = map.get("v")
        && !matches!(first, 0..=0x3b | 0x60..=0x7b | 0xf4..=0xf6 | 0xf9..=0xfb)
    {
        return None;
    }
    let sequence = map.number("sq")?;
    let id = map.number("aid")?;
    match map.text("st")? {
        "active" if id == sequence => Some(()),
        "cleared" if id < sequence => Some(()),
        _ => None,
    }
}

fn event(map: &Map<'_>) -> Option<()> {
    let key = map.text("k")?;
    if key == "device.boot" {
        return boot::validate(map).map(|_| ());
    }
    state::key(key)?;
    (!key.starts_with("data.")).then_some(())?;
    state::slot(map.text("src")?)?;
    let severity = map.number("sev")?;
    state::alarm_severity(key).is_none().then_some(())?;
    state::event_severity(key)
        .unwrap_or(0..=4)
        .contains(&severity)
        .then_some(())?;
    if matches!(key, "queue.dropped" | "queue.reset") {
        return queue_report(map).map(|_| ());
    }
    if let Some(details) = map.get("d") {
        let d = Map::parse(details)?;
        match key {
            "clock.anchor" => {
                (d.number("b")? == map.number("b")?).then_some(())?;
                d.number("m")?;
                boot::utc(&d, "t")?;
            }
            "can.id_lost" => {
                d.number("bus")?;
                d.number("id")?;
            }
            "sec.auth_fail" => matches!(d.text("iface")?, "usb" | "console").then_some(())?,
            "cfg.changed" => {
                matches!(d.text("by")?, "usb" | "cmd").then_some(())?;
                d.get("keys")?;
                d.get("cfg")?;
            }
            _ => {}
        }
    }
    Some(())
}

/// A device queue event. Its own E identity is independent of the affected ring.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueReport {
    /// Restart at zero under a higher boot.
    Reset(crate::QueueRing),
    /// A final range. The counts do not identify individual positions.
    Dropped {
        /// Affected sequence space.
        ring: crate::QueueRing,
        /// First position in the inclusive envelope.
        first: u32,
        /// Last position in the inclusive envelope.
        last: u32,
        /// Actual skips, overwrites and failed NOR writes.
        records: u32,
        /// Subset of actual drops that were stuck. Omitted on wire when zero.
        stuck: u32,
    },
}

pub(super) fn queue_report(map: &Map<'_>) -> Option<QueueReport> {
    (map.text("mt")? == "evt").then_some(())?;
    let d = Map::parse(map.get("d")?)?;
    let ring = match d.text("ring")? {
        "e" => crate::QueueRing::Event,
        "t" => crate::QueueRing::Telemetry,
        _ => return None,
    };
    match map.text("k")? {
        "queue.reset" => {
            d.get("why")?;
            return Some(QueueReport::Reset(ring));
        }
        "queue.dropped" => {}
        _ => return None,
    }
    // Acceptance closes this range at the sender (§4.8.3). There
    // may be gaps, so recs need not equal the inclusive span.
    let first = d.number("from")?;
    let last = d.number("to")?;
    // The device queues the final report after the drops. Only E
    // positions are comparable to the reporter's own E sequence.
    if ring == crate::QueueRing::Event && last >= map.number("sq")? {
        return None;
    }
    let records = d.number("recs")?;
    let stuck = if d.get("stuck").is_some() {
        let count = d.number("stuck")?;
        (1..=records).contains(&count).then_some(count)?
    } else {
        0
    };
    if records == 0 || records - 1 > last.checked_sub(first)? {
        return None;
    }
    Some(QueueReport::Dropped {
        ring,
        first,
        last,
        records,
        stuck,
    })
}

fn counters(map: &Map<'_>, names: &[&str]) -> Option<()> {
    for name in names {
        if map.get(name).is_some() {
            map.unsigned(name)?;
        }
    }
    Some(())
}

fn diagnostics(map: &Map<'_>) -> Option<()> {
    map.number("up")?;
    if let Some(bytes) = map.get("q") {
        let q = Map::parse(bytes)?;
        counters(&q, &["recs", "drop", "old", "quar"])?;
        if q.get("pct").is_some() && q.number("pct")? > 100 {
            return None;
        }
    }
    if let Some(bytes) = map.get("can") {
        for entry in array(bytes)? {
            let bus = Map::parse(entry)?;
            bus.number("bus")?;
            if !matches!(
                bus.text("st")?,
                "active" | "passive" | "off" | "nolist" | "closed"
            ) {
                return None;
            }
            counters(&bus, &["rx", "kept", "err", "boff", "lost"])?;
        }
    }
    if let Some(bytes) = map.get("mdm") {
        let modem = Map::parse(bytes)?;
        counters(&modem, &["rec", "conn"])?;
        if modem.get("tech").is_some() {
            modem.text("tech")?;
        }
        if modem.get("reg").is_some() && !matches!(modem.text("reg")?, "home" | "roaming" | "none")
        {
            return None;
        }
        optional_integer(&modem, "rssi")?;
    }
    if let Some(bytes) = map.get("clk") {
        let clock = Map::parse(bytes)?;
        counters(&clock, &["ntp_age", "gnss_age"])?;
        optional_integer(&clock, "d_ms")?;
    }
    if map.get("rst").is_some() {
        map.text("rst")?;
    }
    if let Some([first, ..]) = map.get("temp") {
        // The deterministic parser already checked preferred finite floats.
        if !matches!(first, 0..=0x3b | 0xf9..=0xfb) {
            return None;
        }
    }
    Some(())
}

fn optional_integer(map: &Map<'_>, name: &str) -> Option<()> {
    matches!(map.get(name), None | Some([0..=0x3b, ..])).then_some(())
}
