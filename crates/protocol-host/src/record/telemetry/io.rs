use super::{Cursor, RecordError};

/// An entry with its original scalar representation.
#[derive(Debug)]
pub struct Entry<'a> {
    /// Diagnostic or profile identifier, including zero.
    pub id: u16,
    /// Unmodified value even when unusable.
    pub raw: &'a [u8],
    /// Dictionary interpretation before scaling.
    pub reading: Reading,
}

/// Raw dictionary reading. Signed 128 bits cover the union of i32 and u64 exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// Valid raw integer before the dictionary divisor.
    Value(i128),
    /// Unknown or profile-defined identifier.
    Opaque,
    /// Known identifier with a bad width, value or inconsistent context.
    Unusable,
}

pub(super) fn entries(value: &[u8]) -> Result<Vec<Entry<'_>>, RecordError> {
    let mut input = Cursor(value);
    let mut entries = Vec::new();
    while !input.0.is_empty() {
        let id = u16::from_be_bytes(input.array().ok_or(RecordError::Io)?);
        if entries.iter().any(|entry: &Entry<'_>| entry.id == id) {
            return Err(RecordError::Io);
        }
        let raw = input.value().ok_or(RecordError::Io)?;
        entries.push(Entry {
            id,
            raw,
            reading: scalar(id, raw).unwrap_or(Reading::Unusable),
        });
    }
    for pending in [0xd400, 0xd500] {
        if entries
            .iter()
            .any(|e| e.id == pending && e.reading == Reading::Value(0))
            && let Some(age) = entries.iter_mut().find(|e| e.id == pending + 2)
        {
            age.reading = Reading::Unusable;
        }
    }
    Ok(entries)
}

fn scalar(id: u16, raw: &[u8]) -> Option<Reading> {
    // Controller and queue pairs have identical layouts on both channels.
    let field = match id {
        0xd200..=0xd209 | 0xd500..=0xd503 => id - 0x100,
        _ => id,
    };
    let byte = |max: u8| {
        let [v] = raw else { return None };
        (*v <= max).then_some(i128::from(*v))
    };
    let value = match field {
        0xd002 | 0xd100 => byte(5)?,
        0xd006 => byte(4)?,
        0xd105 | 0xd106 => byte(u8::MAX)?,
        0xd109 => byte(1)?,
        0xd300 => byte(2)?,
        0xd301 => byte(8)?,
        0xd401 => byte(100)?,
        0xd005 | 0xd302..=0xd305 => i128::from(i16::from_be_bytes(raw.try_into().ok()?)),
        0xd702 => i128::from(i32::from_be_bytes(raw.try_into().ok()?)),
        0xd001 | 0xd101 | 0xd102 | 0xd600..=0xd602 => {
            i128::from(u64::from_be_bytes(raw.try_into().ok()?))
        }
        0xd402 | 0xd700 | 0xd701 => {
            let age = u32::from_be_bytes(raw.try_into().ok()?);
            if age == u32::MAX {
                return None;
            }
            i128::from(age)
        }
        0xd000 | 0xd003 | 0xd004 | 0xd103 | 0xd104 | 0xd107 | 0xd108 | 0xd306 | 0xd307 | 0xd400
        | 0xd403 | 0xd603 | 0xd604 => i128::from(u32::from_be_bytes(raw.try_into().ok()?)),
        _ => return Some(Reading::Opaque),
    };
    Some(Reading::Value(value))
}
