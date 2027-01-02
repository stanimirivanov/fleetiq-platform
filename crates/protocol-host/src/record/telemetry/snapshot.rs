//! Nonpersistent candidates. Keep ordering and queue history outside the reader.
mod limits;
use super::{CheckedPacket, Cursor, PacketProposal, event::valid_scope};
use std::collections::BTreeSet;

/// Only produced after agreement on the entire single-item envelope.
pub struct Snapshot<'a> {
    kind: u8,
    body: &'a [u8],
    key: [u32; 3],
    descriptors: Vec<(u8, &'a [u8])>,
    positions: Vec<(u32, u32)>,
    next: Option<u32>,
}

impl std::fmt::Debug for Snapshot<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshot")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl<'a> CheckedPacket<'a> {
    /// Discard malformed bodies without closing the framed stream.
    #[must_use]
    pub fn snapshot(self, proposal: &PacketProposal) -> Option<Snapshot<'a>> {
        let bytes = self.bytes();
        let kind = self.agree(proposal)?.kind;
        let body = bytes.get(14..bytes.len().checked_sub(5)?)?;
        let mut input = Cursor(body);
        let key = [input.word()?, input.word()?, input.word()?];
        if key.contains(&0) {
            return None;
        }
        let mut snapshot = Snapshot {
            kind,
            body,
            key,
            descriptors: Vec::new(),
            positions: Vec::new(),
            next: None,
        };
        match kind {
            0x12 => snapshot.metadata(input)?,
            0x13 => snapshot.status(input)?,
            _ => return None,
        }
        Some(snapshot)
    }
}

impl<'a> Cursor<'a> {
    fn descriptor(&mut self) -> Option<(u8, &'a [u8])> {
        let [tag @ 1..=255] = self.array()? else {
            return None;
        };
        Some((tag, self.value()?))
    }
}

impl<'a> Snapshot<'a> {
    /// Packet type, original body and boot, connection, revision.
    #[must_use]
    pub const fn original(&self) -> (u8, &'a [u8], [u32; 3]) {
        (self.kind, self.body, self.key)
    }

    /// Validated recognized descriptors in wire order.
    #[must_use]
    pub fn descriptors(&self) -> &[(u8, &'a [u8])] {
        &self.descriptors
    }

    /// Activation boots in inventory order followed by the reporting boot.
    #[must_use]
    pub fn boots(&self) -> Vec<i64> {
        self.positions
            .iter()
            .map(|(boot, _)| i64::from(*boot))
            .chain([i64::from(self.key[0])])
            .collect()
    }

    /// Check activation positions against confirmed EVENT period starts.
    /// An empty boundary list means verified original continuity.
    #[must_use]
    pub fn coherent(&self, boundaries: &[i64]) -> bool {
        let period = |boot: u32| {
            boundaries
                .iter()
                .copied()
                .filter(|b| *b <= i64::from(boot))
                .max()
                .unwrap_or(0)
        };
        let current = period(self.key[0]);
        let mut seen = BTreeSet::new();
        self.positions.iter().all(|&(boot, sequence)| {
            let start = period(boot);
            seen.insert((start, sequence))
                && (start != current || self.next.is_none_or(|next| sequence < next))
        })
    }

    fn metadata(&mut self, mut input: Cursor<'a>) -> Option<()> {
        let caps = input.word()?;
        let [count @ 0..=2] = input.array()? else {
            return None;
        };
        let mut buses = [0; 2];
        let mut text = BTreeSet::new();
        while !input.0.is_empty() {
            let (tag, value) = input.descriptor()?;
            match tag {
                1..=6 => {
                    if !text.insert(tag)
                        || value.len() > 64
                        || std::str::from_utf8(value)
                            .ok()?
                            .chars()
                            .any(char::is_control)
                    {
                        return None;
                    }
                }
                0x10 => {
                    let [bus, slot, formats @ 1..=3, r @ ..] = value else {
                        return None;
                    };
                    let reference = u32::from_be_bytes(r.try_into().ok()?);
                    let parent = buses.get_mut(usize::from(*bus))?;
                    if *parent != 0 || (reference != 0 && (*slot == 0 || caps & 16 == 0)) {
                        return None;
                    }
                    *parent = *formats;
                }
                0x83 => {}
                0x80.. => continue,
                _ => return None,
            }
            self.descriptors.push((tag, value));
        }
        if !text.contains(&2)
            || !text.contains(&4)
            || buses.iter().filter(|b| **b != 0).count() != usize::from(count)
        {
            return None;
        }
        limits::validate(caps, buses, &self.descriptors)
    }

    fn status(&mut self, mut input: Cursor<'a>) -> Option<()> {
        input.take(8)?;
        let [0..=4, clock @ 0..=2] = input.array()? else {
            return None;
        };
        let age = input.word()?;
        if clock == 0 && age != u32::MAX {
            return None;
        }
        let mut seen = BTreeSet::new();
        while !input.0.is_empty() {
            let (tag, value) = input.descriptor()?;
            let scope = match (tag, value) {
                (0x20, [bus @ 0..=1, 0..=5]) => *bus,
                (0x21, [queue @ 0..=1, 0..=100 | 255, rest @ ..]) => {
                    let mut bounds = Cursor(rest);
                    let oldest = bounds.word()?;
                    let next = bounds.word()?;
                    if oldest > next {
                        return None;
                    }
                    if !bounds.0.is_empty() {
                        let first = bounds.word()?;
                        let last = bounds.word()?;
                        if !bounds.0.is_empty() || first > last || last >= next {
                            return None;
                        }
                    }
                    if *queue == 0 {
                        self.next = Some(next);
                    }
                    *queue
                }
                (0x22, [0..=1, entries @ ..]) => {
                    self.inventory(Cursor(entries))?;
                    0
                }
                (0x84, [bus @ 0..=1, a, b, c, d])
                    if u16::from_be_bytes([*a, *b]) <= u16::from_be_bytes([*c, *d]) =>
                {
                    *bus
                }
                (0x85, [scope @ (0..=1 | 255), known, active])
                    if *known > 0
                        && *known <= if *scope == 255 { 31 } else { 7 }
                        && active & !known == 0 =>
                {
                    *scope
                }
                (0x84 | 0x85, _) => return None,
                (0x80.., _) => continue,
                _ => return None,
            };
            if !seen.insert((tag, scope)) {
                return None;
            }
            self.descriptors.push((tag, value));
        }
        Some(())
    }

    fn inventory(&mut self, mut input: Cursor<'_>) -> Option<()> {
        while !input.0.is_empty() {
            let code = u16::from_be_bytes(input.array()?);
            let [0..=3, bus, slot] = input.array()? else {
                return None;
            };
            let boot = input.word()?;
            let sequence = input.word()?;
            if !valid_scope(code, bus, slot)
                || boot == 0
                || boot > self.key[0]
                || self.positions.len() >= 64
            {
                return None;
            }
            self.positions.push((boot, sequence));
        }
        Some(())
    }
}
