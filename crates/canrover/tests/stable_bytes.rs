//! Receipt preimages from independent, already encoded CBOR spans.
#![cfg(test)]

use fleetiq_canrover::{Rejection, StableBytes};
use fleetiq_test_support::settings;
use hegel::{TestCase, generators as gs};

#[hegel::test(settings())]
fn only_outer_publication_fields_can_disappear(tc: TestCase) {
    let binary = tc.draw(gs::binary().min_size(1).max_size(23));
    let number = tc.draw(gs::integers::<u8>().max_value(23));
    let mut array = tc.draw(gs::permutations(&[0x01, 0x02, 0xf6, 0xf5]));
    let typed = if tc.draw(gs::booleans()) {
        b"\xf9\x3c\x00".as_slice()
    } else {
        b"\x01"
    };
    let mut extension = b"ax\xa2ah\x85".to_vec();
    extension.append(&mut array);
    extension.extend(typed);
    extension.extend(b"btp");
    extension.push(0x40 + u8::try_from(binary.len()).unwrap());
    extension.extend(binary);
    let expected = [b"\xa1".as_slice(), &extension].concat();
    let mut history = b"\xa3ah".to_vec();
    history.push(if tc.draw(gs::booleans()) { 0xf5 } else { 0xf4 });
    history.extend(&extension);
    history.extend(b"btp");
    history.push(number);
    for input in [
        history,
        [b"\xa2".as_slice(), &extension, b"btp\x18\x18"].concat(),
        [b"\xa2ah\xf5".as_slice(), &extension].concat(),
        expected.clone(),
    ] {
        let stable = StableBytes::from_publication(&input).unwrap();
        assert_eq!(stable.as_bytes(), expected);
    }
}

#[test]
fn rewrites_the_shortest_map_count_at_both_width_boundaries() {
    for (count, original, reduced) in [
        (23, b"\xb8\x19".as_slice(), b"\xb7".as_slice()),
        (24, b"\xb8\x1a", b"\xb8\x18"),
        (255, b"\xb9\x01\x01", b"\xb8\xff"),
        (256, b"\xb9\x01\x02", b"\xb9\x01\x00"),
    ] {
        let mut input = [original, b"ah\xf5btp\x01"].concat();
        let mut expected = reduced.to_vec();
        for n in 0..count {
            let pair = format!("c{n:03}\0");
            input.extend(pair.as_bytes());
            expected.extend(pair.as_bytes());
        }
        assert_eq!(
            StableBytes::from_publication(&input).unwrap().as_bytes(),
            expected
        );
    }
}

#[test]
fn only_finite_floats_at_the_shortest_exact_width_are_stable() {
    for value in [
        b"\xf9\x00\x00".as_slice(),
        b"\xf9\x80\x00",
        b"\xf9\x00\x01",
        b"\xf9\x7b\xff",
        b"\xfa\x33\x00\x00\x00",
        b"\xfa\x47\x80\x00\x00",
        b"\xfa\x3f\x80\x00\x01",
        b"\xfb\x3f\xf0\x00\x00\x00\x00\x00\x01",
    ] {
        let bytes = [b"\xa1ax".as_slice(), value].concat();
        assert_eq!(
            StableBytes::from_publication(&bytes).unwrap().as_bytes(),
            bytes
        );
    }
    for value in [
        b"\xf9\x7c\x00".as_slice(),
        b"\xf9\xfe\x00",
        b"\xfa\x7f\x80\x00\x00",
        b"\xfa\x3f\x80\x00\x00",
        b"\xfa\x33\x80\x00\x00",
        b"\xfa\x80\x00\x00\x00",
        b"\xfb\x3f\xf0\x00\x00\x00\x00\x00\x00",
        b"\xfb\x7f\xf8\x00\x00\x00\x00\x00\x00",
    ] {
        assert_eq!(
            StableBytes::from_publication(&[b"\xa1ax".as_slice(), value].concat()),
            Err(Rejection::Format)
        );
    }
}

#[test]
fn malformed_extensions_and_publication_fields_have_no_preimage() {
    for frame in [
        b"\xa1ah\x00".as_slice(),
        b"\xa1btp\xf6",
        b"\xa1at\x9f\x01\xff",
        b"\xa1ax\x81\xa2ah\x01ah\x02",
        b"\xa1ax\xa2btp\x00ah\x00",
        b"\xa1ax\x5b\xff\xff\xff\xff\xff\xff\xff\xff",
        b"\xa1ax\x58\x01\x00",
        b"\xa1ax\x81\x18\x00",
        b"\xa1ax\xa1\x01\xf6",
        b"\xbf\xff",
        b"\xa1ax\x81\x81\x81\x81\x81\x81\x81\x81\x00",
        b"\xa1ax\xf7",
    ] {
        assert_eq!(StableBytes::from_publication(frame), Err(Rejection::Format));
    }
}
