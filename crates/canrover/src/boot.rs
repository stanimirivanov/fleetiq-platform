//! The device.boot subset of FMS sections 4.3.1, 4.3.5 and 4.7.
use crate::cbor::Map;
use std::num::NonZeroU32;

fn details(bytes: &[u8]) -> Option<()> {
    let details = Map::parse(bytes)?;
    if !matches!(
        details.text("rst")?,
        "power_on" | "watchdog" | "software" | "low_power" | "pin" | "other"
    ) || details.text("fw")?.is_empty()
    {
        return None;
    }
    details.number("slot")?;
    Some(())
}

// Pinned FMS schema's utcms interval. An acquisition before clock
// synchronization stays monotonic even if publication has a UTC clock.
pub(super) const UTC: std::ops::RangeInclusive<u64> = 1_577_836_800_000..=4_102_444_800_000;

pub(super) fn utc(map: &Map<'_>, name: &str) -> Option<()> {
    UTC.contains(&map.unsigned(name)?).then_some(())
}

pub(super) fn timing(map: &Map<'_>) -> Option<()> {
    acquisition(map, "t", "m")
}

pub(super) fn acquisition(map: &Map<'_>, absolute: &str, monotonic: &str) -> Option<()> {
    if map.get("tp").is_some() {
        utc(map, "tp")?;
    }
    let quality = Map::parse(map.get("tq")?)?;
    if quality.get("lo").is_some() || quality.get("hi").is_some() {
        // Estimated intervals belong only to the normaliser.
        return None;
    }
    match (quality.text("src")?, map.get(absolute), map.get(monotonic)) {
        ("none", None, Some(_)) if quality.get("age").is_none() => {
            map.number(monotonic)?;
        }
        ("gnss" | "ntp", Some(_), None) => {
            utc(map, absolute)?;
            quality.number("age")?;
        }
        _ => return None,
    }
    Some(())
}

pub(super) fn validate(map: &Map<'_>) -> Option<(NonZeroU32, u32)> {
    map.version()?;
    // A newly provisioned device starts at boot one. A new ring can
    // start at sequence zero, including after a reset on a later boot.
    let boot = NonZeroU32::new(map.number("b")?)?;
    let sequence = map.number("sq")?;
    if map.text("mt")? != "evt"
        || map.text("k")? != "device.boot"
        || map.text("src")? != "dev"
        || map.number("sev")? != 0
        || (map.get("ring").is_some() && map.text("ring")? != "e")
    {
        return None;
    }
    for name in ["org", "did"] {
        if map.get(name).is_some() {
            map.text(name)?;
        }
    }
    if let Some(bytes) = map.get("d") {
        details(bytes)?;
    }
    timing(map)?;
    Some((boot, sequence))
}
