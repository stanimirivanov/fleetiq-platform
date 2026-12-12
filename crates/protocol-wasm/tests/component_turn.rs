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
fn idle_sandbox_drop_wakes_the_epoch_ticker() {
    let sandbox = WasmSandbox::new(Duration::from_secs(60), nonzero_usize(1 << 20)).unwrap();
    with_watchdog("dropping the sandbox must wake its ticker", move || {
        drop(sandbox);
    });
}

fn with_watchdog<T: Send + 'static>(
    message: &str,
    check: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (started, ready) = mpsc::channel();
    let (running, watchdog) = mpsc::channel::<()>();
    let worker = thread::spawn(move || {
        started.send(()).unwrap();
        let result = check();
        drop(running);
        result
    });

    // Start the hang guard once the worker has reached the operation.
    ready.recv().unwrap();
    // The worker closes the channel when the check returns or unwinds.
    assert_eq!(
        watchdog.recv_timeout(Duration::from_secs(3)),
        Err(RecvTimeoutError::Disconnected),
        "{message}"
    );
    worker.join().unwrap()
}
