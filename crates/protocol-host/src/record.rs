//! Recheck record proposals against host-delimited bytes on both sides of IPC.
//! The caller owns CRC, direction, phase, content validation and custody.
use fleetiq_protocol_sdk::record_wire::{ItemProposal, PacketProposal, RecordIdentity};

/// Derive all permitted spans and identities before invoking a reader.
/// Returns no partial result if a length, count or identity is inconsistent.
#[must_use]
pub fn expected_packet(packet: &[u8]) -> Option<PacketProposal> {
    if !(20..=1280).contains(&packet.len())
        || packet.get(..4)? != [0; 4]
        || usize::try_from(u32::from_be_bytes(packet.get(4..8)?.try_into().ok()?)).ok()?
            != packet.len() - 12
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

#[cfg(test)]
mod tests {
    use super::expected_packet;

    // Synthetic framing without CRC. The stream adapter checks CRC separately.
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
    fn no_partial_proposal_for_a_bad_second_record() {
        let original = packet(2, 12);
        let mut wrong = original.clone();
        for (index, value) in [(28, 0), (35, 0), (39, 0), (40, 1), (27, 13)] {
            wrong[index] = value;
            assert!(expected_packet(&wrong).is_none());
            wrong.clone_from(&original);
        }
    }
}
