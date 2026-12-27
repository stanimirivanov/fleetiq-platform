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
    map.text("src") == Some("dev") && map.text("by") == Some("device")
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
    let valid = match key {
        // Device alarms cannot be sent as events.
        "can.bus_off" | "can.error_passive" | "can.open_failed" | "can.no_frames" => false,
        "device.shutdown" | "clock.anchor" => severity == 0,
        "can.id_lost" | "clock.step" | "cfg.changed" => severity == 1,
        "queue.dropped" | "queue.reset" | "modem.recovery" | "cfg.reverted" | "sec.auth_fail"
        | "sec.cmd_reject" | "sec.tls_fail" => severity == 2,
        "queue.error" => severity == 3,
        "fota.state" => severity <= 3,
        _ => severity <= 4,
    };
    valid.then_some(())?;
    if key == "queue.dropped" {
        // Acceptance closes this range at the sender (§4.8.3). There
        // may be gaps, so recs need not equal the inclusive span.
        return drop_report(&Map::parse(map.get("d")?)?);
    }
    if let Some(details) = map.get("d") {
        let d = Map::parse(details)?;
        match key {
            "clock.anchor" => {
                (d.number("b")? == map.number("b")?).then_some(())?;
                d.number("m")?;
                boot::utc(&d, "t")?;
            }
            "queue.reset" => {
                matches!(d.text("ring")?, "e" | "t").then_some(())?;
                d.get("why")?;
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

fn drop_report(d: &Map<'_>) -> Option<()> {
    matches!(d.text("ring")?, "e" | "t").then_some(())?;
    let span = d.number("to")?.checked_sub(d.number("from")?)?;
    let count = d.number("recs")?;
    if d.get("stuck").is_some() && !(1..=count).contains(&d.number("stuck")?) {
        return None;
    }
    (count > 0 && count - 1 <= span).then_some(())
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
