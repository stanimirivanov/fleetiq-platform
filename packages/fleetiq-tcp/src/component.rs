#[allow(
    unsafe_code,
    clippy::same_length_and_capacity,
    clippy::mem_forget,
    reason = "Generated canonical ABI exports use unsafe, allocate buffers with capacity equal to length, and transfer ownership with mem::forget"
)]
mod bindings;
use bindings::exports::fleetiq::records::reader::{Guest, Identity, Item, Packet};

struct Package;

impl Guest for Package {
    fn inspect(bytes: Vec<u8>) -> Packet {
        // The WIT has no error channel. An empty proposal always fails host agreement.
        parse(&bytes).unwrap_or_else(|| Packet {
            kind: 0,
            items: Vec::new(),
        })
    }
}

fn parse(bytes: &[u8]) -> Option<Packet> {
    if !(20..=1280).contains(&bytes.len()) {
        return None;
    }
    let [0, 0, 0, 0, a, b, c, d, payload @ ..] = bytes else {
        return None;
    };
    let (data, trailer) = payload.split_last_chunk::<4>()?;
    if u32::from_be_bytes([*a, *b, *c, *d]) != u32::try_from(data.len()).ok()?
        || u32::from_be_bytes(*trailer) != checksum(data)
    {
        return None;
    }
    let [0xf1, 2, kind, count, bodies @ .., again] = data else {
        return None;
    };
    if count != again || !(1..=16).contains(count) {
        return None;
    }
    let mut remaining = bodies;
    let mut items = Vec::with_capacity(usize::from(*count));
    for _ in 0..*count {
        let (length, tail) = remaining.split_first_chunk::<2>()?;
        let size = u16::from_be_bytes(*length);
        if !(1..=1024).contains(&size) {
            return None;
        }
        let (body, next) = tail.split_at_checked(usize::from(size))?;
        let offset = u16::try_from(12 + bodies.len() - tail.len()).ok()?;
        let key = match (*kind, *count, size) {
            (0x10 | 0x11, _, _) => {
                let (header, rest) = body.split_first_chunk::<4>()?;
                let queue = header.first()?;
                let (boot, rest) = rest.split_first_chunk::<4>()?;
                let boot = u32::from_be_bytes(*boot);
                let sequence = u32::from_be_bytes(*rest.first_chunk()?);
                if *queue != u8::from(*kind == 0x10)
                    || boot == 0
                    || items.iter().any(|item: &Item| {
                        item.key
                            .is_some_and(|k| k.boot == boot && k.sequence == sequence)
                    })
                {
                    return None;
                }
                Some(Identity {
                    queue: *queue,
                    boot,
                    sequence,
                })
            }
            (1, 1, 3..=32)
            | (3 | 4, 1, 4)
            | (5, 1, 10)
            | (0x12, 1, 17..)
            | (0x13, 1, 26..)
            | (0x31, 1, 11..) => None,
            _ => return None,
        };
        items.push(Item { offset, size, key });
        remaining = next;
    }
    remaining
        .is_empty()
        .then_some(Packet { kind: *kind, items })
}

fn checksum(bytes: &[u8]) -> u32 {
    let mut crc = 0;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let polynomial = if crc & 1 == 0 { 0 } else { 0xa001 };
            crc = (crc >> 1) ^ polynomial;
        }
    }
    crc
}
