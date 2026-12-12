//! Public replay execution identity and concurrent initialization.

use std::{sync::Barrier, thread};

use fleetiq_protocol_sdk::replay_wire::replay_fingerprint;
use sha2::{Digest, Sha256};

#[test]
fn concurrent_first_calls_match_the_sha256_of_the_current_policy_and_lockfile() {
    const CALLERS: usize = 8;

    let input = [
        b"fleetiq-replay-policy-2\0".as_slice(),
        include_bytes!("../../../Cargo.lock"),
    ]
    .concat();
    let expected: [u8; 32] = Sha256::digest(input).into();

    let ready = Barrier::new(CALLERS);
    thread::scope(|scope| {
        let callers = [(); CALLERS].map(|()| {
            scope.spawn(|| {
                ready.wait();
                replay_fingerprint()
            })
        });
        for caller in callers {
            assert_eq!(caller.join().unwrap(), expected);
        }
    });
}
