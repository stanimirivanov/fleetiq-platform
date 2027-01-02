use super::*;

fn item(body: &[u8]) -> Item<'_> {
    Item {
        body,
        identity: RecordIdentity {
            queue: 1,
            boot: 7,
            sequence: 1,
        },
    }
}

fn record(tag: u8, value: &[u8]) -> Vec<u8> {
    let mut body = vec![1, 0, 1, 1, 0, 0, 0, 7, 0, 0, 0, 1];
    body.resize(24, 0);
    body.push(tag);
    body.extend(u16::try_from(value.len()).unwrap().to_be_bytes());
    body.extend(value);
    body
}

fn frame(flags: u8, width: u8) -> Vec<u8> {
    let mut group = vec![0, 255, 1, 0, 0, 3, 1, 0, 0, 0, 0, 255, 255, flags, width];
    group.resize(15 + usize::from(width), 0);
    group
}

#[test]
fn legal_lengths_and_every_incomplete_prefix() {
    for flags in [0, 2] {
        for width in 0..=65 {
            let body = record(3, &frame(flags, width));
            let legal = width <= 8 || flags == 2 && [12, 16, 20, 24, 32, 48, 64].contains(&width);
            assert_eq!(item(&body).decode().is_ok(), legal);
            if legal {
                for end in 0..body.len() {
                    assert!(item(&body[..end]).decode().is_err());
                }
            }
        }
    }
}

#[test]
fn equal_ids_keep_wire_order_format_and_unknown_status() {
    let mut group = frame(4, 8);
    group[2] = 3;
    group.extend(&frame(2, 8)[3..]);
    group.extend(&frame(0x43, 8)[3..]);
    let body = record(3, &group);
    let record = item(&body).decode().unwrap();
    let [classic, fd, extended] = record.samples.as_slice() else {
        panic!()
    };
    assert_eq!(classic.format(), FrameFormat::Classical);
    assert_eq!(
        fd.format(),
        FrameFormat::Fd {
            brs: None,
            esi: None
        }
    );
    assert_eq!(
        extended.format(),
        FrameFormat::Fd {
            brs: Some(false),
            esi: Some(false)
        }
    );
    assert!(extended.extended());
    assert!(!fd.extended());
    assert!(classic.saturated());
    assert_eq!(extended.ordinal, 2);
    assert!(!fd.matches_layout(false, 8));
    assert!(!fd.matches_layout(true, 12));
    assert!(fd.matches_layout(true, 8));
    assert_eq!(fd.payload, &[0; 8]);
}

#[test]
fn bad_can_group_cannot_consume_the_following_element() {
    for flags in [8, 128, 0x40, 0x12, 0x22] {
        assert_eq!(
            item(&record(3, &frame(flags, 0))).decode().unwrap_err(),
            RecordError::Can
        );
    }
    for (index, value) in [(0, 2), (1, 0), (2, 0), (2, 2), (5, 8), (14, 1)] {
        let mut group = frame(0, 0);
        group[index] = value;
        let mut body = record(3, &group);
        body[3] = 2;
        body.extend([0x80, 0, 1, 0]);
        assert_eq!(item(&body).decode().unwrap_err(), RecordError::Can);
    }
    let mut group = frame(1, 0);
    group[11..13].fill(0);
    assert!(item(&record(3, &group)).decode().is_err());
    group[11] = 1;
    group[3] = 0x20;
    assert!(item(&record(3, &group)).decode().is_err());
}

#[test]
fn clock_and_counts_are_record_local() {
    let mut body = record(3, &frame(0, 0));
    for (index, value) in [(1, 3), (2, 0), (2, 3), (3, 0), (3, 2)] {
        let mut bad = body.clone();
        bad[index] = value;
        assert!(item(&bad).decode().is_err());
    }
    body[2] = 0;
    body[20..24].fill(255);
    assert_eq!(item(&body).decode().unwrap().age_s, None);
    body[37] = 1;
    assert_eq!(item(&body).decode().unwrap_err(), RecordError::Time);
    body[12..20].fill(255);
    assert_eq!(item(&body).decode().unwrap_err(), RecordError::Time);
}

#[test]
fn invalid_position_and_misplaced_extensions() {
    let mut gps = [0; 28];
    gps[24] = 2;
    assert!(item(&record(1, &gps)).decode().is_ok());
    for (index, value) in [(8, 127), (12, 127), (22, 150), (24, 1)] {
        let mut invalid = gps;
        invalid[index] = value;
        assert_eq!(
            item(&record(1, &invalid)).decode().unwrap_err(),
            RecordError::Gps
        );
    }
    for tag in [0, 1, 4, 5, 0x82, 0x86] {
        let mut body = record(1, &gps);
        body[3] = 2;
        body.extend([tag, 0, 1, 1]);
        assert!(item(&body).decode().is_err());
    }
}
