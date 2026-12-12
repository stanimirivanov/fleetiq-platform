//! Public sandbox and component turn contract.
#![cfg(test)]

use std::{
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::Duration,
};

use fleetiq_protocol_wasm::WasmSandbox;

#[path = "component_turn/fixture.rs"]
mod fixture;
#[path = "component_turn/framing.rs"]
mod framing;
#[path = "component_turn/processing.rs"]
mod processing;
#[path = "component_turn/session_turn.rs"]
mod session_turn;

use fixture::nonzero_usize;

#[test]
fn idle_sandbox_drops_before_the_next_epoch_tick() {
    with_watchdog("dropping the sandbox must wake its ticker", || {
        let sandbox = WasmSandbox::new(Duration::from_secs(60), nonzero_usize(1 << 20)).unwrap();
        drop(sandbox);
    });
}

fn with_watchdog(message: &str, check: impl FnOnce() + Send + 'static) {
    let (completed, watchdog) = mpsc::channel();
    let worker = thread::spawn(move || {
        check();
        completed.send(()).unwrap();
    });

    assert_ne!(
        watchdog.recv_timeout(Duration::from_secs(3)),
        Err(RecvTimeoutError::Timeout),
        "{message}"
    );
    worker.join().unwrap();
}
