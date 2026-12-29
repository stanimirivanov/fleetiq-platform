//! Synthetic independent two-source wire examples.
#![cfg(feature = "plaintext-bench")]

use fleetiq_canrover::{BootProfile, bench::Publication};

const LIVE: &str = "fms/v1/demo/dev/CR1-000017/tlm/live";
const FIRST: &[u8] = b"\xa3af\x81\x84\x19\x01\xa7\x00H12345678\x01cbus\x00csrcba1";
const SECOND: &[u8] = b"\xa3af\x81\x84\x19\x03\xaa\x0aGabcdefg\x03cbus\x01csrcba2";

fn batch(a: &[u8], b: &[u8]) -> Vec<u8> {
    [
        b"\xa7ab\x01ap\x82".as_slice(),
        a,
        b,
        b"bm0\x00bmtctlmbpv\x82\x01\x00bsq\x00btq\xa1csrcdnone",
    ]
    .concat()
}

fn profile() -> BootProfile<'static> {
    BootProfile {
        org: "demo",
        did: "CR1-000017",
        max_payload: 1400,
        artifact_sha256: [0; 32],
    }
}

#[test]
fn keep_both_buses_in_wire_order_and_preserve_every_byte() {
    let profile = profile();
    let wire = batch(SECOND, FIRST);
    let Ok(Publication::Queued(record)) = profile.bench_publication(LIVE, &wire) else {
        panic!("valid two-source telemetry");
    };
    assert_eq!(record.original().stable().as_bytes(), wire);
    let [battery, loco] = record.frames() else {
        panic!("two frames")
    };
    assert_eq!(
        (battery.bus, battery.id, battery.offset_ms, battery.count),
        (1, 0x3aa, 10, 3)
    );
    assert_eq!(battery.data, b"abcdefg");
    assert_eq!((battery.slot, loco.slot), ("a2", "a1"));
    assert_eq!((loco.bus, loco.id), (0, 0x1a7));
    assert_eq!(loco.data, b"12345678");
    assert!(
        profile
            .bench_publication(LIVE, &batch(FIRST, FIRST))
            .is_err()
    );
    for (offset, value) in [(6, 0xab), (7, 0), (9, 0x48), (22, 0), (29, b'1')] {
        let mut bad = SECOND.to_vec();
        bad[offset] = value;
        assert!(
            profile
                .bench_publication(LIVE, &batch(FIRST, &bad))
                .is_err()
        );
    }
}
