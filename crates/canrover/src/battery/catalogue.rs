//! The pinned entries are all byte aligned. Extract in the declared
//! byte order before checking signed sentinels, scaling or applying offsets.
use std::fmt;

/// The exact number kind proposed across WIT.
#[derive(Clone, PartialEq, Eq)]
pub enum Value {
    /// Unscaled integers, enumeration codes and bit fields.
    Integer(i64),
    /// Fixed-point catalogue quantities in canonical base ten.
    Decimal(String),
}

/// One present sample, including explicit nulls. A missing field has no
/// reading at all, even if its identifier was present in the batch.
#[derive(Clone, PartialEq, Eq)]
pub enum Reading {
    /// Quality 0.
    Good(Value),
    /// Quality 2, no WIT value.
    NotAvailable,
    /// Quality 3, no WIT value.
    SourceError,
    /// Quality 4, retain the number with a warning.
    OutOfRange(Value),
}

impl Reading {
    /// Original FMS quality code, before WIT projection.
    pub fn quality(&self) -> u8 {
        match self {
            Self::Good(_) => 0,
            Self::NotAvailable => 2,
            Self::SourceError => 3,
            Self::OutOfRange(_) => 4,
        }
    }

    /// Only actual measurements can become observations.
    pub fn value(&self) -> Option<&Value> {
        match self {
            Self::Good(value) | Self::OutOfRange(value) => Some(value),
            Self::NotAvailable | Self::SourceError => None,
        }
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Value(..)")
    }
}

impl fmt::Debug for Reading {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reading")
            .field("quality", &self.quality())
            .finish_non_exhaustive()
    }
}

/// A signal in the pinned catalogue. Its index is independent of
/// catalogue entry order, output ordinal and dense column position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Signal {
    /// Stable catalogue index.
    pub index: u16,
    /// Device-scoped signal key.
    pub key: &'static str,
    /// Case-sensitive UCUM source unit.
    pub unit: &'static str,
}

impl Signal {
    /// Resolve a catalogue index, including those from reordered columns.
    pub fn lookup(index: u16) -> Option<Self> {
        let (key, unit) = match index {
            0 => ("battery.soc", "%"),
            1 => ("battery.voltage", "V"),
            2 => ("battery.current", "A"),
            3 => ("battery.temperature", "Cel"),
            4 => ("battery.status_bits", "1"),
            5 => ("battery.charge_current_limit", "A"),
            6 => ("battery.discharge_current_limit", "A"),
            7 => ("battery.discharged_energy", "kW.h"),
            8 => ("battery.cell_voltage_max", "mV"),
            9 => ("battery.cell_voltage_min", "mV"),
            10 => ("battery.mode", "1"),
            _ => return None,
        };
        Some(Self { index, key, unit })
    }
}

pub(super) fn indexes(id: u32, extended: bool) -> &'static [u16] {
    match (id, extended) {
        (0x301, false) => &[0, 1, 2, 3, 4],
        (0x302, false) => &[5, 6, 7],
        (0x303, false) => &[8, 9],
        (0x404, false) => &[10],
        _ => &[],
    }
}

// The largest coefficient is u32::MAX * 10. Integer arithmetic also
// preserves the sign of a negative measurement between -1 and zero.
fn decimal(hundredths: i64) -> Value {
    let magnitude = hundredths.unsigned_abs();
    let sign = if hundredths < 0 { "-" } else { "" };
    let text = format!("{sign}{}.{:02}", magnitude / 100, magnitude % 100);
    Value::Decimal(text.trim_end_matches('0').trim_end_matches('.').into())
}

pub(super) fn extract(
    catalogue: super::Catalogue,
    index: u16,
    data: &[u8],
) -> Option<(i64, Reading)> {
    use Reading::{Good, NotAvailable, OutOfRange, SourceError};
    use Value::Integer;
    let raw = match index {
        0 => i64::from(*data.get(4)?),
        1 | 5 | 8 => i64::from(u16::from_be_bytes(*data.first_chunk()?)),
        2 => i64::from(i16::from_be_bytes(data.get(2..4)?.try_into().ok()?)),
        3 => i64::from(*data.get(5)?),
        4 => i64::from(*data.get(6)?),
        6 | 9 => i64::from(u16::from_be_bytes(data.get(2..4)?.try_into().ok()?)),
        7 => i64::from(u32::from_le_bytes(data.get(4..8)?.try_into().ok()?)),
        10 => i64::from(*data.first()?),
        _ => return None,
    };
    let reading = match (index, raw) {
        (0 | 3, 255) | (8 | 9, 65535) => NotAvailable,
        (0, 254) | (2, 32767) => SourceError,
        (0, 0..=200) => Good(decimal(raw * 50)),
        (0, _) => OutOfRange(decimal(raw * 50)),
        (1, 0..=10000) => Good(decimal(raw)),
        (1, _) => OutOfRange(decimal(raw)),
        (2, -10000..=10000) | (5..=7, _) => Good(decimal(raw * 10)),
        (2, _) => OutOfRange(decimal(raw * 10)),
        (3, _) => {
            let temperature = raw
                - match catalogue {
                    super::Catalogue::Original => 40,
                    super::Catalogue::Corrected => 42,
                };
            if (-40..=120).contains(&temperature) {
                Good(Integer(temperature))
            } else {
                OutOfRange(Integer(temperature))
            }
        }
        _ => Good(Integer(raw)),
    };
    Some((raw, reading))
}
