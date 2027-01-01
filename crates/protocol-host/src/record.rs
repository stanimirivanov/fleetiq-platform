//! Recheck record proposals against host-delimited bytes on both sides of IPC.
//! The caller owns phase, content validation and custody.
pub mod telemetry;
use fleetiq_protocol_sdk::record_wire::{ItemProposal, PacketProposal, RecordIdentity};

/// Device-to-platform phase selected by the authenticated host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    /// Only a supported HELLO is legal.
    Hello,
    /// The host has accepted the session.
    Authorized,
}

/// Result for one prefix. No case consumes the caller's buffer.
#[derive(Debug)]
pub enum Preflight<'a> {
    /// Retain the prefix, or discard it on EOF.
    NeedMore,
    /// Discard this session without resynchronizing or replying.
    Close,
    /// Submit only these bytes to the isolated reader.
    Ready(CheckedPacket<'a>),
}

/// An envelope with all identities checked, before any custody decision.
#[derive(Debug)]
pub struct CheckedPacket<'a> {
    bytes: &'a [u8],
    expected: PacketProposal,
}

impl<'a> CheckedPacket<'a> {
    /// One packet, excluding any following stream bytes.
    #[must_use]
    pub const fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// Release only host-derived spans after complete agreement with the reader.
    /// No item-level validity or receipt is implied.
    #[must_use]
    pub fn agree(self, proposal: &PacketProposal) -> Option<PacketProposal> {
        (proposal == &self.expected).then_some(self.expected)
    }
}

/// Bound a single packet before inspecting any bodies. The adapter owns EOF and deadlines.
#[must_use]
pub fn preflight(input: &[u8], phase: Phase) -> Preflight<'_> {
    let Some(header) = input.first_chunk::<8>() else {
        return Preflight::NeedMore;
    };
    let Some(total) = packet_length(*header) else {
        return Preflight::Close;
    };
    let Some(bytes) = input.get(..total) else {
        return Preflight::NeedMore;
    };
    match expected_packet(bytes) {
        Some(expected) if (expected.kind == 1) == (phase == Phase::Hello) => {
            Preflight::Ready(CheckedPacket { bytes, expected })
        }
        _ => Preflight::Close,
    }
}

fn packet_length(header: [u8; 8]) -> Option<usize> {
    let [0, 0, 0, 0, a, b, c, d] = header else {
        return None;
    };
    let length = usize::try_from(u32::from_be_bytes([a, b, c, d])).ok()?;
    if !(8..=1268).contains(&length) {
        return None;
    }
    Some(length + 12)
}

fn crc_arc(bytes: &[u8]) -> u32 {
    let mut crc = 0_u16;
    for byte in bytes {
        crc ^= u16::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ if crc & 1 == 1 { 0xa001 } else { 0 };
        }
    }
    u32::from(crc)
}

/// Derive all permitted spans and identities before invoking a reader.
/// Returns no partial result if a length, count or identity is inconsistent.
#[must_use]
pub fn expected_packet(packet: &[u8]) -> Option<PacketProposal> {
    if packet_length(*packet.first_chunk()?)? != packet.len()
        || crc_arc(packet.get(8..packet.len() - 4)?).to_be_bytes() != *packet.last_chunk::<4>()?
        || packet.get(8..10)? != [0xf1, 2]
    {
        return None;
    }
    let kind = *packet.get(10)?;
    let count = *packet.get(11)?;
    let end = packet.len() - 5;
    if !(1..=16).contains(&count) || *packet.get(end)? != count {
        return None;
    }
    let queue = match kind {
        0x10 => Some(1),
        0x11 => Some(0),
        0x01 | 0x03..=0x05 | 0x12 | 0x13 | 0x31 if count == 1 => None,
        _ => return None,
    };
    let mut items = Vec::with_capacity(usize::from(count));
    let mut cursor = 12;
    for _ in 0..count {
        let size = u16::from_be_bytes(packet.get(cursor..cursor + 2)?.try_into().ok()?);
        if !(1..=1024).contains(&size) {
            return None;
        }
        cursor += 2;
        let offset = u16::try_from(cursor).ok()?;
        if !match kind {
            1 => (3..=32).contains(&size),
            3 | 4 => size == 4,
            5 => size == 10,
            0x12 => size >= 17,
            0x13 => size >= 26,
            0x31 => size >= 11,
            _ => true,
        } {
            return None;
        }
        let body = packet.get(..end)?.get(cursor..cursor + usize::from(size))?;
        let key = if let Some(queue) = queue {
            let prefix = body.get(..12)?;
            let boot = u32::from_be_bytes(prefix.get(4..8)?.try_into().ok()?);
            let sequence = u32::from_be_bytes(prefix.get(8..12)?.try_into().ok()?);
            let identity = RecordIdentity {
                queue,
                boot,
                sequence,
            };
            if *prefix.first()? != queue
                || boot == 0
                || items.iter().any(|i: &ItemProposal| i.key == Some(identity))
            {
                return None;
            }
            Some(identity)
        } else {
            None
        };
        items.push(ItemProposal { offset, size, key });
        cursor += body.len();
    }
    (cursor == end).then_some(PacketProposal { kind, items })
}

/// Only host-originated control replies in the isolated rc.3 profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControlReply {
    /// Accept (true) or refuse (false) the supported HELLO.
    Welcome(bool),
    /// Echo an opaque probe token.
    Pong([u8; 4]),
    /// Exact queue declaration and durable status.
    Reset([u8; 11]),
    /// One exact terminal disposition.
    Receipt([u8; 26]),
}

impl ControlReply {
    /// Build a single-item receipt after custody proof.
    #[must_use]
    pub fn receipt(key: RecordIdentity, digest: [u8; 16], quarantined: bool) -> Self {
        let mut item = [0; 26];
        item[0] = key.queue;
        item[1..5].copy_from_slice(&key.boot.to_be_bytes());
        item[5..9].copy_from_slice(&key.sequence.to_be_bytes());
        item[9] = u8::from(quarantined);
        item[10..].copy_from_slice(&digest);
        Self::Receipt(item)
    }

    /// Encode one complete major-2 envelope with a zero-extended CRC.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        let (kind, body): (u8, &[u8]) = match &self {
            Self::Welcome(true) => (2, &[0]),
            Self::Welcome(false) => (2, &[1]),
            Self::Pong(token) => (4, token),
            Self::Receipt(body) => (0x20, body),
            Self::Reset(body) => (6, body),
        };
        let size = match self {
            Self::Welcome(_) => 1,
            Self::Pong(_) => 4,
            Self::Reset(_) => 11,
            Self::Receipt(_) => 26,
        };
        let mut bytes = vec![0, 0, 0, 0, 0, 0, 0, 7 + size, 0xf1, 2, kind, 1, 0, size];
        bytes.extend_from_slice(body);
        bytes.push(1);
        bytes.extend_from_slice(&crc_arc(bytes.split_at(8).1).to_be_bytes());
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::expected_packet;

    fn seal(bytes: &mut [u8]) {
        let end = bytes.len() - 4;
        let crc = super::crc_arc(&bytes[8..end]);
        bytes[end..].copy_from_slice(&crc.to_be_bytes());
    }

    fn packet(count: u8, size: u16) -> Vec<u8> {
        let mut bytes = vec![0, 0, 0, 0, 0, 0, 0, 0, 0xf1, 2, 0x10, count];
        for sequence in 0..count {
            bytes.extend(size.to_be_bytes());
            let mut body = vec![1, 0, 0, 0, 0, 0, 0, 7, 0, 0, 0, sequence];
            body.resize(usize::from(size), 0);
            bytes.extend(body);
        }
        let length = u32::try_from(bytes.len() - 7).unwrap();
        bytes[4..8].copy_from_slice(&length.to_be_bytes());
        bytes.extend([count, 0, 0, 0, 0]);
        seal(&mut bytes);
        bytes
    }

    #[test]
    fn enforces_item_and_packet_limits() {
        assert_eq!(expected_packet(&packet(16, 12)).unwrap().items.len(), 16);
        assert!(expected_packet(&packet(17, 12)).is_none());
        assert!(expected_packet(&packet(1, 11)).is_none());
        assert!(expected_packet(&packet(1, 1024)).is_some());
        assert!(expected_packet(&packet(1, 1025)).is_none());
        assert!(expected_packet(&packet(2, 640)).is_none());
    }

    #[test]
    fn rejects_trailing_data_and_nonzero_upper_crc() {
        assert_eq!(super::crc_arc(b"123456789"), 0xbb3d);
        let mut data = packet(1, 13);
        data[13] = 12;
        seal(&mut data);
        assert!(expected_packet(&data).is_none());
        let mut data = packet(1, 12);
        let end = data.len() - 4;
        data[end] = 1;
        assert!(expected_packet(&data).is_none());
    }

    #[test]
    fn no_partial_proposal_for_a_bad_second_record() {
        let original = packet(2, 12);
        let mut wrong = original.clone();
        for (index, value) in [(28, 0), (35, 0), (39, 0), (40, 1), (27, 13)] {
            wrong[index] = value;
            seal(&mut wrong);
            let mut custody_calls = 0;
            if let super::Preflight::Ready(checked) =
                super::preflight(&wrong, super::Phase::Authorized)
            {
                let original_proposal = expected_packet(&original).unwrap();
                if checked.agree(&original_proposal).is_some() {
                    custody_calls += 1;
                }
            }
            assert_eq!(custody_calls, 0);
            assert!(matches!(
                super::preflight(&wrong, super::Phase::Authorized),
                super::Preflight::Close
            ));
            wrong.clone_from(&original);
        }
    }
}
