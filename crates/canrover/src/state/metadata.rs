//! ID lists and the bounded metadata fields accompanying them.
use super::{Map, array, optional_number, slot, text};
use std::{collections::BTreeSet, fmt};

/// Provenance of the device's active CAN filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Unedited published template.
    Template,
    /// Locally edited template.
    Changed,
    /// Configured on the device.
    Device,
}

/// One source slot's CAN ID list. The corresponding original publication
/// preserves all other metadata, including unknown minor extensions.
#[derive(Clone, PartialEq, Eq)]
pub struct IdList {
    /// Source slot within the device.
    pub slot: String,
    /// Optional CAN bus number.
    pub bus: Option<u32>,
    /// Template provenance.
    origin: Origin,
    /// Published template name when known.
    name: Option<String>,
    /// Published template version when known.
    version: Option<u32>,
    /// Published template CRC-32 when known.
    hash: Option<u32>,
    /// Current entries' CRC-32.
    pub crc: u32,
}

impl IdList {
    /// Template provenance.
    #[must_use]
    pub const fn origin(&self) -> Origin {
        self.origin
    }

    /// Published template name when known.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Published template version when known.
    #[must_use]
    pub const fn version(&self) -> Option<u32> {
        self.version
    }

    /// Published template CRC-32 when known.
    #[must_use]
    pub const fn hash(&self) -> Option<u32> {
        self.hash
    }
}

impl fmt::Debug for IdList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdList").finish_non_exhaustive()
    }
}

fn optional_text(map: &Map<'_>, keys: &[&str]) -> Option<()> {
    for name in keys {
        if map.get(name).is_some() {
            map.text(name)?;
        }
    }
    Some(())
}

fn hex_text(value: &str, width: usize, upper: bool) -> bool {
    value.len() == width
        && value.bytes().all(|b| {
            b.is_ascii_digit()
                || if upper {
                    matches!(b, b'A'..=b'F')
                } else {
                    matches!(b, b'a'..=b'f')
                }
        })
}

fn crc(value: &str) -> Option<u32> {
    hex_text(value, 8, false).then_some(())?;
    u32::from_str_radix(value, 16).ok()
}

fn source(map: &Map<'_>) -> Option<IdList> {
    let id = map.text("slot")?;
    slot(id)?;
    let bus = optional_number(map, "bus").ok()?;
    if bus.is_some_and(|n| n > 15)
        || map.text("kind")?.is_empty()
        || map.get("cat").is_some()
        || (map.get("tag").is_some() && map.text("tag")?.chars().count() > 32)
    {
        return None;
    }
    let list = Map::parse(map.get("list")?)?;
    let origin = match list.text("origin")? {
        "template" => Origin::Template,
        "changed" => Origin::Changed,
        "device" => Origin::Device,
        _ => return None,
    };
    let name = if list.get("name").is_some() {
        let value = list.text("name")?;
        (1..=23).contains(&value.chars().count()).then_some(())?;
        Some(value.to_owned())
    } else {
        None
    };
    let hash = if list.get("hash").is_some() {
        Some(crc(list.text("hash")?)?)
    } else {
        None
    };
    let version = optional_number(&list, "ver").ok()?;
    if origin != Origin::Device && (name.is_none() || version.is_none() || hash.is_none()) {
        return None;
    }
    Some(IdList {
        slot: id.to_owned(),
        bus,
        origin,
        name,
        version,
        hash,
        crc: crc(list.text("crc")?)?,
    })
}

pub(super) fn lists(map: &Map<'_>) -> Option<Vec<IdList>> {
    let dev = Map::parse(map.get("dev")?)?;
    let hw = Map::parse(dev.get("hw")?)?;
    let limits = Map::parse(map.get("lim")?)?;
    if dev.text("type")?.is_empty()
        || dev.text("fw")?.is_empty()
        || hw.text("model")?.is_empty()
        || hw.text("hwid")?.is_empty()
        || !(512..=16_384).contains(&limits.number("maxp")?)
        || optional_number(&limits, "inflight")
            .ok()?
            .is_some_and(|n| !(1..=20).contains(&n))
        || map.text("enc")? != "cbor"
    {
        return None;
    }
    for (object, keys) in [(&dev, &["prof", "bl"][..]), (&hw, &["rev"][..])] {
        optional_text(object, keys)?;
    }
    for (field, keys) in [
        ("mdm", &["model", "fw", "imei"][..]),
        ("sim", &["iccid"][..]),
    ] {
        if let Some(bytes) = dev.get(field) {
            optional_text(&Map::parse(bytes)?, keys)?;
        }
    }
    if dev.get("uid").is_some() && !hex_text(dev.text("uid")?, 24, true)
        || map.get("cfg").is_some() && !hex_text(map.text("cfg")?, 16, false)
        || map.get("clk").is_some() && !matches!(map.text("clk")?, "auto" | "gnss" | "ntp")
    {
        return None;
    }
    let mut caps = BTreeSet::new();
    for item in array(map.get("caps")?)? {
        caps.insert(text(item)?).then_some(())?;
    }
    let mut slots = Vec::new();
    for item in array(map.get("src")?)? {
        let entry = source(&Map::parse(item)?)?;
        if slots.iter().any(|s: &IdList| s.slot == entry.slot) {
            return None;
        }
        slots.push(entry);
    }
    Some(slots)
}
